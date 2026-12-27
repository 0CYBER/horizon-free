use crate::{
    Config, ModCopies, Mode, Track,
    shards::Shards,
    velocity::VelocityTracker,
    wal::{self, Allocator, Batch, RecordKind, Writer},
};
use horizon_core::provenance::{
    Actor, Alert, AlertKind, Cause, Census, Flush, Held, Location, MintSource, Minted, Origin,
    Pass, Place, Policy, Query, Report, Sink, StackId, Transaction, Verdict,
};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque},
    fs::{self, File, OpenOptions},
    io::{self, Write},
    ops::Range,
    path::Path,
    sync::{Arc, Mutex},
    time::Instant,
};

// StackId's value equality deliberately ignores identity. Every key below uses raw IDs.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum LocationKey {
    PlayerSlot(u128, u16),
    EnderChest(u128, u16),
    Block(u32, [i32; 3], u16),
    Entity(u128, u16),
    Nested(u64, u16),
}

impl LocationKey {
    pub(crate) fn from_location(location: Location) -> Option<Self> {
        Some(match location {
            Location::PlayerSlot { player, slot } => Self::PlayerSlot(player, slot),
            Location::EnderChest { player, slot } => Self::EnderChest(player, slot),
            Location::Block { dim, pos, slot } => Self::Block(dim, pos, slot),
            Location::Entity { uuid, slot } => Self::Entity(uuid, slot),
            Location::Nested { within, index } => Self::Nested(within.raw(), index),
            _ => return None,
        })
    }

    pub(crate) fn location(self) -> Location {
        match self {
            Self::PlayerSlot(player, slot) => Location::PlayerSlot { player, slot },
            Self::EnderChest(player, slot) => Location::EnderChest { player, slot },
            Self::Block(dim, pos, slot) => Location::Block { dim, pos, slot },
            Self::Entity(uuid, slot) => Location::Entity { uuid, slot },
            Self::Nested(id, index) => Location::Nested {
                within: StackId::from_raw(id),
                index,
            },
        }
    }

    pub(crate) fn place(self) -> PlaceKey {
        match self {
            Self::PlayerSlot(player, _) | Self::EnderChest(player, _) => PlaceKey::Player(player),
            Self::Block(dim, [x, _, z], _) => {
                PlaceKey::Chunk(dim, x.div_euclid(16), z.div_euclid(16))
            }
            Self::Entity(uuid, _) => PlaceKey::Entity(uuid),
            Self::Nested(parent, _) => PlaceKey::Nested(parent),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) enum PlaceKey {
    Player(u128),
    Chunk(u32, i32, i32),
    EntityChunk(u32, i32, i32),
    Mod(Arc<str>),
    // Transactions cannot derive a chunk from an entity UUID or an unobserved parent.
    Entity(u128),
    Nested(u64),
}

impl PlaceKey {
    fn from_place(place: Place) -> Option<Self> {
        Some(match place {
            Place::Player(player) => Self::Player(player),
            Place::Chunk { dim, cx, cz } => Self::Chunk(dim, cx, cz),
            Place::EntityChunk { dim, cx, cz } => Self::EntityChunk(dim, cx, cz),
            Place::Mod(name) => Self::Mod(name.into()),
            _ => return None,
        })
    }

    fn provisional(&self) -> bool {
        matches!(self, Self::Entity(_) | Self::Nested(_))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ActiveEntry {
    pub(crate) item: Arc<str>,
    pub(crate) count: u32,
    pub(crate) home: LocationKey,
    pub(crate) place: PlaceKey,
    pub(crate) parent: u64,
    pub(crate) missing_since_tick: Option<u64>,
}

/// The `missing_since_tick` of a stack that an unclean open found no save confirming: it may be
/// anywhere it was since, but no census of its home has missed it.
pub(crate) const UNCONFIRMED: u64 = u64::MAX;

/// The `missing_since_tick` of a stack that a native mod removed from a player via
/// `Actor::Mod` / `Cause::ModWrite` into an external store (e.g. auction house, market, stash).
/// Exempt from [`LOST_AFTER`] retirement until it reappears in-world or is delivered back.
pub(crate) const MOD_HELD: u64 = u64::MAX - 1;

impl ActiveEntry {
    /// A census of its home has missed it (and no mod took it into an external store).
    fn missed(&self) -> bool {
        self.missed_since().is_some()
    }

    /// The tick a census of its home first missed it.
    fn missed_since(&self) -> Option<u64> {
        self.missing_since_tick
            .filter(|&tick| tick != UNCONFIRMED && tick != MOD_HELD)
    }

    /// The tick a census of its home first missed it, if [`Inner::retire_lost`] retires it.
    fn retirable_missed_since(&self) -> Option<u64> {
        self.missed_since()
    }

    /// A mod removed it from its last home into an external store.
    fn mod_held(&self) -> bool {
        self.missing_since_tick == Some(MOD_HELD)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TerminalState {
    Retired,
    Consumed,
}

pub(crate) type WatchedCounts = BTreeMap<Arc<str>, u64>;
pub(crate) type VehicleCounts = BTreeMap<u128, WatchedCounts>;

#[derive(Clone, Debug)]
pub(crate) struct SealedState {
    pub(crate) ids: HashSet<u64>,
    pub(crate) sealed: bool,
    /// Shared with every other place whose totals are the same zeros ([`State::share`]).
    pub(crate) watched: Option<Arc<WatchedCounts>>,
    pub(crate) vehicles: VehicleCounts,
}

#[derive(Clone, Debug)]
pub(crate) struct PendingCollision {
    pub(crate) candidate: ActiveEntry,
    pub(crate) actor: Option<Actor>,
    // Replay cannot attest that this candidate is still live in the new process.
    pub(crate) live: bool,
}

#[derive(Clone)]
pub(crate) struct State {
    pub(crate) instance: u16,
    pub(crate) high_water_seq: u64,
    /// The high-water mark of the last checkpoint, the one the store opened from or a later one
    /// this process wrote: a checkpoint keeps none of this instance's ended IDs.
    pub(crate) checkpoint_high_water: u64,
    pub(crate) held: HashSet<u64>,
    pub(crate) active: HashMap<u64, ActiveEntry>,
    pub(crate) minted: HashMap<u64, Minted>,
    pub(crate) sources: HashMap<u64, MintSource>,
    children: HashMap<u64, BTreeSet<u64>>,
    homes: HashMap<PlaceKey, HashSet<u64>>,
    pub(crate) terminal: HashMap<u64, TerminalState>,
    pub(crate) departed: HashMap<u64, PlaceKey>,
    pub(crate) sealed_places: crate::shards::Shards<PlaceKey, SealedState>,
    pub(crate) pending_collisions: HashMap<u64, Vec<PendingCollision>>,
    candidates: HashMap<PlaceKey, HashSet<u64>>,
    /// The all-zero watched totals in use, one map each: see [`State::share`].
    zero_counts: Vec<Arc<WatchedCounts>>,
    /// The retirable entity-gear IDs a census of their home missed, by the tick it first did: what
    /// [`Inner::retire_lost`] retires, found without a pass over every active ID.
    lost: BTreeSet<(u64, u64)>,
    /// Total active IDs a census of their home has missed (retirable or not).
    missed: usize,
    /// Whether `State::apply` maintains `sealed_places`. The writer's shadow leaves it `false`:
    /// checkpoints borrow the ledger's copy-on-write `sealed_places` shards instead of keeping a
    /// second copy in memory.
    track_sealed: bool,
}

impl State {
    pub(crate) fn new(instance: u16) -> Self {
        Self {
            instance,
            high_water_seq: 0,
            checkpoint_high_water: 0,
            held: HashSet::new(),
            active: HashMap::new(),
            minted: HashMap::new(),
            sources: HashMap::new(),
            children: HashMap::new(),
            homes: HashMap::new(),
            terminal: HashMap::new(),
            departed: HashMap::new(),
            // Region saves keep updating the ledger during a checkpoint. Bound the
            // copy on first write to about 128 entries at two million sealed places.
            sealed_places: crate::shards::Shards::with_shards(16_384),
            pending_collisions: HashMap::new(),
            candidates: HashMap::new(),
            zero_counts: Vec::new(),
            lost: BTreeSet::new(),
            missed: 0,
            track_sealed: true,
        }
    }

    /// `counts`, or the equal map already in use when every total is zero. A seal records a zero
    /// for each watched item it covered, so nearly every chunk a server saves has the same zeros:
    /// one map for them all instead of one per chunk. Totals with a stack in them stay their own,
    /// so the zeros kept are one map per watched list ever configured.
    pub(crate) fn share(&mut self, counts: Arc<WatchedCounts>) -> Arc<WatchedCounts> {
        if counts.values().any(|&total| total != 0) {
            return counts;
        }
        if let Some(shared) = self.zero_counts.iter().find(|shared| **shared == counts) {
            return shared.clone();
        }
        self.zero_counts.push(counts.clone());
        counts
    }

    /// A copy for the writer's shadow: everything except `sealed_places`, which checkpoints borrow
    /// copy-on-write from the ledger instead of keeping a second copy in memory.
    pub(crate) fn for_shadow(&self) -> Self {
        Self {
            instance: self.instance,
            high_water_seq: self.high_water_seq,
            checkpoint_high_water: self.checkpoint_high_water,
            held: self.held.clone(),
            active: self.active.clone(),
            minted: self.minted.clone(),
            sources: self.sources.clone(),
            children: self.children.clone(),
            homes: self.homes.clone(),
            terminal: self.terminal.clone(),
            departed: self.departed.clone(),
            sealed_places: crate::shards::Shards::new(),
            pending_collisions: self.pending_collisions.clone(),
            candidates: self.candidates.clone(),
            zero_counts: Vec::new(),
            lost: self.lost.clone(),
            missed: self.missed,
            track_sealed: false,
        }
    }

    /// How many active IDs a census of their home has missed.
    pub(crate) fn missed_count(&self) -> usize {
        self.missed
    }

    /// A published checkpoint's compaction: the snapshot keeps none of this instance's ended
    /// IDs (`ids`), and an unknown ID of this instance at or below its high-water mark (`mark`)
    /// ended before it. The ledger and the writer's shadow apply it at the same point between
    /// records.
    pub(crate) fn compact(&mut self, ids: &[u64], mark: u64) {
        for id in ids {
            self.terminal.remove(id);
        }
        self.checkpoint_high_water = self.checkpoint_high_water.max(mark);
    }

    #[cfg(test)]
    pub(crate) fn for_checkpoint(&self) -> Self {
        Self {
            high_water_seq: self.high_water_seq,
            held: self.held.clone(),
            active: self.active.clone(),
            minted: self.minted.clone(),
            sources: self.sources.clone(),
            terminal: self.terminal.clone(),
            departed: self.departed.clone(),
            sealed_places: self.sealed_places.clone(),
            pending_collisions: self.pending_collisions.clone(),
            ..Self::new(self.instance)
        }
    }

    /// Whether `other` holds the same state, derived indexes included, and both indexes of missed
    /// IDs match their entries: the first difference found.
    #[cfg(test)]
    pub(crate) fn same_as(&self, other: &Self) -> Result<(), String> {
        use std::fmt::Debug;
        fn sorted<T: Debug>(items: impl Iterator<Item = T>) -> Vec<String> {
            let mut out: Vec<_> = items.map(|item| format!("{item:?}")).collect();
            out.sort();
            out
        }
        fn set(ids: &HashSet<u64>) -> BTreeSet<u64> {
            ids.iter().copied().collect()
        }
        fn parts(state: &State, include_sealed: bool) -> Vec<(&'static str, Vec<String>)> {
            let lost: BTreeSet<_> = (state.active.iter())
                .filter_map(|(&id, entry)| Some((entry.retirable_missed_since()?, id)))
                .collect();
            let missed = state.active.values().filter(|entry| entry.missed()).count();
            let mut out = vec![
                (
                    "marks",
                    vec![format!(
                        "instance={} high_water={} checkpoint_high_water={} missed={}",
                        state.instance,
                        state.high_water_seq,
                        state.checkpoint_high_water,
                        state.missed
                    )],
                ),
                ("held", sorted(state.held.iter())),
                ("active", sorted(state.active.iter())),
                ("minted", sorted(state.minted.iter())),
                ("sources", sorted(state.sources.iter())),
                ("children", sorted(state.children.iter())),
                (
                    "homes",
                    sorted(state.homes.iter().map(|(place, ids)| (place, set(ids)))),
                ),
                ("terminal", sorted(state.terminal.iter())),
                ("departed", sorted(state.departed.iter())),
                (
                    "pending_collisions",
                    sorted(state.pending_collisions.iter()),
                ),
                (
                    "candidates",
                    sorted(
                        state
                            .candidates
                            .iter()
                            .map(|(place, ids)| (place, set(ids))),
                    ),
                ),
                ("lost", sorted(state.lost.iter())),
                ("lost against active", sorted(lost.iter())),
                ("missed", vec![state.missed.to_string()]),
                ("missed against active", vec![missed.to_string()]),
            ];
            if include_sealed {
                out.push((
                    "sealed_places",
                    sorted(state.sealed_places.iter().map(|(place, saved)| {
                        (
                            place,
                            set(&saved.ids),
                            saved.sealed,
                            &saved.watched,
                            &saved.vehicles,
                        )
                    })),
                ));
            }
            out
        }
        if !other.track_sealed && !other.sealed_places.is_empty() {
            return Err("shadow state unexpectedly holds sealed_places".into());
        }
        let include_sealed = self.track_sealed && other.track_sealed;
        let (mine, theirs) = (parts(self, include_sealed), parts(other, include_sealed));
        let check_index = |parts: &[(&str, Vec<String>)]| {
            let find = |name: &str| &parts.iter().find(|(n, _)| *n == name).unwrap().1;
            find("lost") == find("lost against active")
                && find("missed") == find("missed against active")
        };
        if !check_index(&mine) || !check_index(&theirs) {
            return Err("an index of missed IDs doesn't match the entries".into());
        }
        for ((name, a), (_, b)) in mine.iter().zip(&theirs) {
            if a != b {
                let only_a: Vec<_> = a.iter().filter(|x| !b.contains(x)).take(5).collect();
                let only_b: Vec<_> = b.iter().filter(|x| !a.contains(x)).take(5).collect();
                return Err(format!(
                    "{name} differs ({} against {}): only here {only_a:?}, only there {only_b:?}",
                    a.len(),
                    b.len()
                ));
            }
        }
        Ok(())
    }

    fn observe_id(&mut self, id: u64) {
        let id = StackId::from_raw(id);
        if id.instance() == self.instance {
            self.high_water_seq = self.high_water_seq.max(id.seq());
        }
    }

    pub(crate) fn set_active(&mut self, id: u64, entry: ActiveEntry) {
        self.observe_id(id);
        let place = entry.place.clone();
        let home = entry.home;
        let parent = entry.parent;
        let is_missed = entry.missed();
        let retirable = entry.retirable_missed_since();
        let old = self.active.insert(id, entry);
        let was_missed = old.as_ref().is_some_and(ActiveEntry::missed);
        if is_missed && !was_missed {
            self.missed += 1;
        } else if !is_missed && was_missed {
            self.missed -= 1;
        }
        let was_retirable = old.as_ref().and_then(ActiveEntry::retirable_missed_since);
        if was_retirable != retirable {
            if let Some(tick) = was_retirable {
                self.lost.remove(&(tick, id));
            }
            if let Some(tick) = retirable {
                self.lost.insert((tick, id));
            }
        }
        let previous_parent = old.as_ref().map_or(0, |entry| entry.parent);
        if previous_parent != parent {
            self.remove_child(previous_parent, id);
            if parent != 0 {
                self.children.entry(parent).or_default().insert(id);
            }
        }
        if let Some(old) = old {
            if old.home != home || old.place != place {
                self.clear_pending(id);
            }
            if old.place == place {
                return;
            }
            // A move between distinct holders proves this former home is stale
            // unless a later durable save places the ID there again.
            if !old.place.provisional() {
                self.departed.insert(id, old.place.clone());
            }
            self.remove_home(id, &old.place);
        }
        self.homes.entry(place).or_default().insert(id);
    }

    fn remove_child(&mut self, parent: u64, child: u64) {
        if let std::collections::hash_map::Entry::Occupied(mut entry) = self.children.entry(parent)
        {
            entry.get_mut().remove(&child);
            if entry.get().is_empty() {
                entry.remove();
            }
        }
    }

    fn remove_home(&mut self, id: u64, place: &PlaceKey) {
        if let std::collections::hash_map::Entry::Occupied(mut home) =
            self.homes.entry(place.clone())
        {
            home.get_mut().remove(&id);
            if home.get().is_empty() {
                home.remove();
            }
        }
    }

    fn terminate(&mut self, id: u64, terminal: TerminalState) {
        if let Some(old) = self.active.remove(&id) {
            self.remove_child(old.parent, id);
            self.remove_home(id, &old.place);
            if old.missed() {
                self.missed -= 1;
            }
            if let Some(tick) = old.retirable_missed_since() {
                self.lost.remove(&(tick, id));
            }
        }
        self.observe_id(id);
        self.minted.remove(&id);
        self.sources.remove(&id);
        self.terminal.insert(id, terminal);
        self.departed.remove(&id);
        self.clear_pending(id);
    }

    pub(crate) fn apply(&mut self, tick: u64, record: &RecordKind) {
        match record {
            RecordKind::Taint(id) => {
                self.held.insert(*id);
            }
            RecordKind::Release(id) => {
                self.held.remove(id);
            }
            RecordKind::Mint {
                id, entry, source, ..
            }
            | RecordKind::Split {
                id, entry, source, ..
            } => {
                self.minted.remove(id);
                // A crash's rollback brought back an ended ID: see `Inner::sight`.
                self.terminal.remove(id);
                self.sources.insert(*id, *source);
                self.set_active(*id, entry.clone());
            }
            RecordKind::Move { id, entry } => self.set_active(*id, entry.clone()),
            RecordKind::Minted(minted) => {
                let id = minted.id.raw();
                if id != 0 && !self.active.contains_key(&id) && !self.terminal.contains_key(&id) {
                    self.observe_id(id);
                    self.minted.entry(id).or_insert_with(|| minted.clone());
                }
            }
            RecordKind::Merge { id, .. } | RecordKind::Retire { id } => {
                self.terminate(*id, TerminalState::Retired);
            }
            RecordKind::Consume { id } => self.terminate(*id, TerminalState::Consumed),
            RecordKind::Load {
                place,
                ids,
                unloaded,
            } => {
                self.mark_missing(tick, place, ids);
                if self.track_sealed
                    && let Some(old) = self.sealed_places.get_mut(place)
                {
                    old.sealed = *unloaded;
                }
            }
            RecordKind::Seal {
                place,
                ids,
                watched,
                vehicles,
            } => {
                self.mark_missing(tick, place, ids);
                if !self.track_sealed {
                    return;
                }
                if ids.is_empty() && watched.is_none() {
                    self.sealed_places.remove(place);
                } else {
                    let watched = watched.clone().map(|counts| self.share(counts));
                    self.sealed_places.insert(
                        place.clone(),
                        SealedState {
                            ids: ids.clone(),
                            sealed: false,
                            watched,
                            vehicles: vehicles.clone(),
                        },
                    );
                }
            }
            RecordKind::Pending { id, sight } => self.add_pending(*id, sight.clone()),
            RecordKind::ClearPending { id } => self.clear_pending(*id),
            RecordKind::ClearCandidate { id, place } => {
                if let std::collections::hash_map::Entry::Occupied(mut entry) =
                    self.pending_collisions.entry(*id)
                {
                    entry
                        .get_mut()
                        .retain(|sight| &sight.candidate.place != place);
                    if entry.get().is_empty() {
                        entry.remove();
                    }
                }
                self.remove_candidate(*id, place);
            }
        }
    }

    pub(crate) fn add_pending(&mut self, id: u64, sight: PendingCollision) {
        // One stack is in one slot: its latest sight is where it is now. An earlier sight
        // that no census has confirmed is the way it came, not a second stack.
        self.clear_pending(id);
        self.candidates
            .entry(sight.candidate.place.clone())
            .or_default()
            .insert(id);
        self.pending_collisions.insert(id, vec![sight]);
    }

    fn clear_pending(&mut self, id: u64) {
        if let Some(sights) = self.pending_collisions.remove(&id) {
            for sight in sights {
                self.remove_candidate(id, &sight.candidate.place);
            }
        }
    }

    fn remove_candidate(&mut self, id: u64, place: &PlaceKey) {
        if let std::collections::hash_map::Entry::Occupied(mut entry) =
            self.candidates.entry(place.clone())
        {
            entry.get_mut().remove(&id);
            if entry.get().is_empty() {
                entry.remove();
            }
        }
    }

    fn mark_missing(&mut self, tick: u64, place: &PlaceKey, ids: &HashSet<u64>) {
        if let Some(home) = self.homes.get(place) {
            for id in home.difference(ids) {
                let entry = self.active.get_mut(id).unwrap();
                if !entry.missed() && !entry.mod_held() {
                    entry.missing_since_tick = Some(tick);
                    if entry.missed() {
                        self.missed += 1;
                    }
                    if let Some(tick) = entry.retirable_missed_since() {
                        self.lost.insert((tick, *id));
                    }
                }
            }
        }
    }
}

pub(crate) struct Ledger {
    config: Config,
    watched: Arc<[Arc<str>]>,
    empty_counts: Option<Arc<WatchedCounts>>,
    mint_items: Arc<[Arc<str>]>,
    history: wal::History,
    inner: Mutex<Inner>,
}

struct Inner {
    state: State,
    allocator: Allocator,
    writer: Writer,
    recovery_bound: Option<u64>,
    /// The bound is an earlier crash's, carried across a clean shutdown: only the first loads of
    /// the places it left in doubt can bring back what that crash's save held.
    carried_only: bool,
    /// After a crash: the IDs whose home no save confirmed, which the open marked missing.
    recovered: HashSet<u64>,
    /// After a crash: the places the log knows to hold or to have held IDs, until their first
    /// load in this process, which brings back what the crash left on the disk.
    to_restore: Shards<PlaceKey, ()>,
    /// After a crash: the places whose first load ran in this process, with the IDs that load
    /// showed, until a save seals them. What they held came from the crash's disk, and no save has
    /// confirmed it since.
    restored_unsaved: HashMap<PlaceKey, HashSet<u64>>,
    /// The IDs of `restored_unsaved`, each with how many of those places showed it.
    restored_ids: HashMap<u64, usize>,
    /// Whether the census being observed is such a first load.
    restoring: bool,
    /// After a crash: the IDs it left in doubt, until the ledger next places them: a sighting
    /// elsewhere that only the log or a first load showed, or a finding tagged post_crash.
    unsure: HashSet<u64>,
    /// The batches made since the writer last got any: see `Inner::ship`.
    unsent: Vec<wal::Queued>,
    /// The records in `unsent`, and the most it held back for a full writer queue.
    unsent_records: usize,
    held_back_peak: usize,
    /// [`wal::Queued::bytes`] of `unsent`; the most that waited for the writer at once (held back
    /// and queued), and the bound on it.
    unsent_bytes: usize,
    pending_peak: usize,
    pending_cap: usize,
    /// The places this process has a census of and has not unloaded. A load census of one
    /// of them shows live state, not what storage holds.
    live: HashSet<PlaceKey>,
    alert_log: Option<File>,
    alerts: Vec<Alert>,
    alert_count: u64,
    alert_counts: [u64; 5],
    recent_alerts: VecDeque<Alert>,
    velocity: VelocityTracker,
    notify: bool,
    mod_copies: ModCopies,
    quarantine: bool,
    dry_run: HashSet<u64>,
    published_held: HashSet<u64>,
    standing_dirty: bool,
    hold_limit_reached: bool,
    alert_tick: u64,
    reported: HashSet<(u8, u64, Arc<str>, String)>,
    /// `(id, item, home, post_crash)` of unknown previously observed IDs already reported at
    /// that home in this process (capped at `MAX_HELD`; restarts re-alert once by design):
    /// re-censusing the same stack is the same finding, not a new resurrection at every sweep.
    unknown_reported: HashSet<(u64, Arc<str>, LocationKey, bool)>,
    // Only outstanding reservations can introduce an ID below the observed high-water mark.
    reserved: BTreeMap<u64, u64>,
    stopped: bool,
    /// The latest tick a census or a transaction came with, and the IDs [`Inner::retire_lost`]
    /// retired since the start.
    last_tick: u64,
    retired_lost: u64,
    /// Saves that held the server thread over [`SLOW_SAVE`], and the last of them (its time and
    /// tick).
    slow_saves: u64,
    last_slow_save: Option<(std::time::Duration, u64)>,
    /// How long the last save held the server thread.
    last_save_held: std::time::Duration,
}

#[cfg(test)]
impl Ledger {
    pub(crate) fn with_state<R>(&self, read: impl FnOnce(&State) -> R) -> R {
        read(&self.inner.lock().unwrap().state)
    }

    /// How many batches wait for the writer.
    pub(crate) fn unsent_batches(&self) -> usize {
        self.inner.lock().unwrap().unsent.len()
    }

    /// The records held back for the writer, and the bytes held back and queued.
    pub(crate) fn pending(&self) -> (usize, usize) {
        let inner = self.inner.lock().unwrap();
        (
            inner.unsent_records,
            inner.unsent_bytes + inner.writer.queued_bytes(),
        )
    }

    /// Sets the bound on what waits for the writer.
    pub(crate) fn bound_pending(&self, bytes: usize) {
        self.inner.lock().unwrap().pending_cap = bytes;
    }

    /// Stalls the writer until the returned sender sends or drops.
    pub(crate) fn stall_writer(&self) -> std::sync::mpsc::Sender<()> {
        self.inner.lock().unwrap().writer.stall()
    }

    /// Asks the writer to bind the crash state to the store as it is now, as the open does.
    pub(crate) fn ask_rebind(&self) -> std::io::Result<()> {
        let inner = self.inner.lock().unwrap();
        inner.writer.bind(inner.crash_doubt())
    }

    /// The writer degrades as the ledger's enqueue degrades it when it falls behind.
    pub(crate) fn degrade_writer(&self) {
        self.inner.lock().unwrap().writer.overflow(1, 1);
    }

    pub(crate) fn writer_degraded(&self) -> bool {
        self.inner.lock().unwrap().writer.is_degraded()
    }

    /// Whether `place`'s first load after a crash is still to come.
    pub(crate) fn restores(&self, place: &PlaceKey) -> bool {
        self.inner.lock().unwrap().to_restore.contains_key(place)
    }

    /// How many places' first load after a crash is still to come.
    pub(crate) fn places_to_restore(&self) -> usize {
        self.inner.lock().unwrap().to_restore.len()
    }

    /// Makes `state` the ledger's, and its writer's shadow, with a crash's ID bound and the places
    /// it left to restore: a test that builds a large ledger without the records that would make
    /// it.
    pub(crate) fn seed(&self, state: State, crash: (u64, &[PlaceKey])) {
        let mut inner = self.inner.lock().unwrap();
        inner.allocator.skip_through(state.high_water_seq).unwrap();
        inner.writer.adopt(state.for_shadow());
        inner.state = state;
        inner.recovery_bound = Some(crash.0);
        for place in crash.1 {
            inner.to_restore.insert(place.clone(), ());
        }
    }

    /// Returns once the writer has done everything sent to it so far.
    pub(crate) fn wait_writer(&self) {
        let mut inner = self.inner.lock().unwrap();
        inner.ship_with(true);
        inner.writer.ping();
    }

    /// The writer's last checkpoint: whether it copied the state, and how long it took to write.
    pub(crate) fn last_checkpoint(&self) -> Option<(bool, std::time::Duration)> {
        let inner = self.inner.lock().unwrap();
        inner
            .writer
            .save_costs()
            .1
            .map(|cost| (cost.full, cost.write))
    }

    /// Saves, and returns how long that held the server thread and whether it copied the state.
    pub(crate) fn save_held(&self) -> (std::time::Duration, Option<bool>) {
        let mut inner = self.inner.lock().unwrap();
        inner.save(false);
        (inner.last_save_held, inner.writer.last_save_full())
    }

    /// The state as the disk gave it, before an unclean open marked unconfirmed homes missing.
    pub(crate) fn replayed<R>(&self, read: impl FnOnce(&State) -> R) -> R {
        let inner = self.inner.lock().unwrap();
        let mut state = inner.state.for_checkpoint();
        for id in &inner.recovered {
            if let Some(entry) = state.active.get_mut(id) {
                entry.missing_since_tick = None;
            }
        }
        read(&state)
    }
}

impl Ledger {
    #[cfg(test)]
    pub(crate) fn synthetic_missing_snapshot(&self, count: u64) -> (usize, usize) {
        let mut inner = self.inner.lock().unwrap();
        for seq in 1..=count {
            inner.state.set_active(
                StackId::new(0, seq).raw(),
                ActiveEntry {
                    item: "minecraft:totem_of_undying".into(),
                    count: 1,
                    home: LocationKey::PlayerSlot(1, 0),
                    place: PlaceKey::Player(1),
                    parent: 0,
                    missing_since_tick: Some(0),
                },
            );
        }
        inner.last_tick = LOST_AFTER;
        inner.retire_lost();
        let snapshot = inner.state.for_checkpoint();
        let active = snapshot.active.len();
        let terminal = snapshot.terminal.len();
        inner.stopped = true;
        (active, terminal)
    }

    pub(crate) fn open(config: Config, world: &Path) -> io::Result<Self> {
        let dir = world.join("horizon-antidupe");
        // Before anything below reads the store: what it reads can't change under it.
        let lock = wal::lock(&dir)?;
        // Before the open writes anything: the files as the last shutdown left them, and the
        // crash state with whether the store still continues the save it was written with.
        let found = wal::binding(&dir);
        let sidecar = wal::read_crash_doubt(&dir).map(|doubt| {
            doubt.map(|doubt| {
                let continued = wal::continues(&dir, &doubt.bindings);
                (doubt, continued)
            })
        });
        // Taken only when it decoded the very bytes `found` names.
        let ahead = wal::take_ahead(&dir).filter(|ahead| {
            found
                .as_ref()
                .is_ok_and(|found| ahead.matches(found, config.instance))
        });
        let (mut state, allocator, writer, post_crash) =
            wal::open_with_config(&dir, config.instance, &config, lock, ahead)?;
        let carried = carried_doubt(post_crash, found, sidecar);
        // A clean start that carries an earlier crash's doubt keeps it to the places it names.
        let carried_only = carried.is_some() && !post_crash;
        if state.held.len() > MAX_HELD {
            return Err(io::Error::other(
                "saved anti-dupe holds exceed the quarantine limit",
            ));
        }
        let recovery_bound = if post_crash {
            Some(allocator.recovery_bound())
        } else {
            carried.as_ref().map(|doubt| doubt.bound)
        };
        let alert_log = if config.log.is_empty() {
            None
        } else {
            let path = world
                .parent()
                .unwrap_or_else(|| Path::new("."))
                .join(&config.log);
            if let Some(parent) = path.parent().filter(|path| !path.as_os_str().is_empty()) {
                fs::create_dir_all(parent)?;
            }
            Some(OpenOptions::new().create(true).append(true).open(path)?)
        };
        let watched: Arc<[Arc<str>]> = if config.track == Track::Valuables {
            config
                .watched
                .iter()
                .map(|item| Arc::from(item.as_str()))
                .collect()
        } else {
            Arc::from([])
        };
        let mint_items = config
            .watched
            .iter()
            .chain(
                config
                    .velocity
                    .rule
                    .iter()
                    .filter(|_| config.velocity.enabled)
                    .flat_map(|rule| &rule.items),
            )
            .map(|item| Arc::from(item.as_str()))
            .collect::<std::collections::BTreeSet<_>>()
            .into_iter()
            .collect();
        // Empty chunk censuses share the same configured zero baseline as replayed seals.
        let empty_counts = (!watched.is_empty()).then(|| {
            let zeros = watched.iter().cloned().map(|item| (item, 0)).collect();
            state.share(Arc::new(zeros))
        });
        let mut ledger = Self {
            empty_counts,
            watched,
            mint_items,
            history: writer.history().clone(),
            inner: Mutex::new(Inner {
                live: HashSet::new(),
                quarantine: config.mode == Mode::Quarantine,
                dry_run: HashSet::new(),
                published_held: HashSet::new(),
                standing_dirty: !state.held.is_empty(),
                hold_limit_reached: false,
                state,
                allocator,
                writer,
                recovery_bound,
                carried_only,
                recovered: HashSet::new(),
                to_restore: Shards::new(),
                restored_unsaved: HashMap::new(),
                restored_ids: HashMap::new(),
                restoring: false,
                unsure: HashSet::new(),
                unsent: Vec::new(),
                unsent_records: 0,
                held_back_peak: 0,
                last_tick: 0,
                retired_lost: 0,
                slow_saves: 0,
                last_slow_save: None,
                last_save_held: std::time::Duration::ZERO,
                unsent_bytes: 0,
                pending_peak: 0,
                pending_cap: MAX_PENDING_BYTES,
                alert_log,
                alerts: Vec::new(),
                alert_count: 0,
                alert_counts: [0; 5],
                recent_alerts: VecDeque::new(),
                velocity: VelocityTracker::new(&config.velocity),
                notify: config.alerts,
                mod_copies: config.mod_copies,
                alert_tick: 0,
                reported: HashSet::new(),
                unknown_reported: HashSet::new(),
                reserved: BTreeMap::new(),
                stopped: false,
            }),
            config,
        };
        if post_crash {
            let inner = ledger.inner.get_mut().unwrap();
            let state = &inner.state;
            for place in (state.sealed_places.keys())
                .chain(state.homes.keys())
                .chain(state.departed.values())
            {
                inner.to_restore.insert(place.clone(), ());
            }
            inner.unsure = state.pending_collisions.keys().copied().collect();
            inner.mark_unconfirmed();
            if let Some(doubt) = carried {
                for place in doubt.places {
                    inner.to_restore.insert(place, ());
                }
            }
        } else if let Some(doubt) = carried {
            // An earlier crash's places, as its own process left them at its shutdown.
            let inner = ledger.inner.get_mut().unwrap();
            for place in doubt.places {
                inner.to_restore.insert(place, ());
            }
        }
        // The crash state on the disk is the writer's to write: bound to the store as this open
        // left it (a dirty open may have repaired the log), or removed with no doubt left.
        wal::kill_point(&dir, "open");
        let inner = ledger.inner.get_mut().unwrap();
        if let Err(err) = inner.writer.bind(inner.crash_doubt()) {
            log::error!("keep the anti-dupe crash state: {err}");
        }
        Ok(ledger)
    }
}

/// [`wal::read_ahead`] for the ledger [`Ledger::open`] will open in `world`.
pub(crate) fn preload(config: &Config, world: &Path) {
    wal::start_ahead(world.join("horizon-antidupe"), config.instance);
}

/// The doubt an earlier process kept at its clean shutdown, when it is still this store's
/// ([`wal::Binding`], `found` before this open wrote anything). After a new crash it adds to the
/// doubt recomputed in full, while the store still continues that save ([`wal::continues`]). One
/// written with another save (restored apart from its store, or the world ran without anti-dupe
/// since) or one that can't be read is dropped with a warning (the open's binding replaces it):
/// the ledger's own state says whether this start is after a crash.
fn carried_doubt(
    post_crash: bool,
    found: io::Result<wal::Binding>,
    sidecar: io::Result<Option<(wal::CrashDoubt, io::Result<bool>)>>,
) -> Option<wal::CrashDoubt> {
    let drop_it = |why: String| {
        log::warn!("anti-dupe crash state dropped: {why}");
        None
    };
    match sidecar {
        Ok(None) => None,
        // A new crash: the run since appended to the store, which still holds the save's
        // snapshot and starts its log with that save's log. A checkpoint since replaced both;
        // the doubt recomputed in full then covers every place the ledger knows.
        Ok(Some((doubt, continued))) if post_crash => match continued {
            Ok(true) => Some(doubt),
            Ok(false) => drop_it(
                "the store no longer continues the save it was written with (a checkpoint since, \
                 or a store restored apart from it)"
                    .into(),
            ),
            Err(err) => drop_it(format!("can't tell which save it belongs to: {err}")),
        },
        Ok(Some((doubt, _))) => match found {
            Ok(found) if doubt.bindings.contains(&found) => Some(doubt),
            Ok(_) => drop_it(
                "it was written with another save of this world (restored apart from it, or the \
                 world ran without anti-dupe since)"
                    .into(),
            ),
            Err(err) => drop_it(format!("can't tell which save it belongs to: {err}")),
        },
        Err(err) => drop_it(format!("can't read it: {err}")),
    }
}

const MAX_HELD: usize = 65_536;
/// What may wait for the writer, held back and queued, before it degrades ([`wal::Queued::bytes`]):
/// about what the old bound of 262,144 small records took. At the S3 world's scale a first load
/// is about 2.8 MiB of it and a save of every place 1.2 MiB (see
/// `the_pending_bound_holds_many_saves_of_the_worlds_scale`).
pub(crate) const MAX_PENDING_BYTES: usize = 64 << 20;

/// An hour of ticks: how long an ID may go unseen by every save before [`Inner::retire_lost`]
/// retires it. A live stack remains in a saved holder, and that holder's save shows it within an
/// autosave or two.
pub(crate) const LOST_AFTER: u64 = 72_000;

/// A save that holds the server thread longer is logged as a warning, which the daily audit reads.
const SLOW_SAVE: std::time::Duration = std::time::Duration::from_millis(100);

/// The crash's doubt to hand the writer: the places not loaded since, with its ID bound.
fn crash_doubt(bound: Option<u64>, to_restore: &Shards<PlaceKey, ()>) -> wal::Doubt {
    bound
        .filter(|_| !to_restore.is_empty())
        .map(|bound| (bound, to_restore.clone()))
}

impl Inner {
    /// What a crash still leaves in doubt: the places not loaded since, with its ID bound.
    fn crash_doubt(&self) -> wal::Doubt {
        crash_doubt(self.recovery_bound, &self.to_restore)
    }

    /// Applies the last checkpoint's compaction once the writer has answered, and sends the
    /// writer's shadow the same compaction after the records made so far.
    fn collect_checkpoint(&mut self) {
        if let Some(seq) = self.writer.collect_checkpoint(&mut self.state) {
            let queued = wal::Queued::compaction(seq, self.last_tick);
            self.unsent_bytes += queued.bytes();
            self.unsent.push(queued);
        }
    }

    fn record(&mut self, tick: u64, records: &mut Vec<RecordKind>, record: RecordKind) {
        if let RecordKind::Move { id, .. }
        | RecordKind::Mint { id, .. }
        | RecordKind::Split { id, .. } = &record
        {
            self.unsure.remove(id);
        }
        self.state.apply(tick, &record);
        records.push(record);
    }

    /// Whether the crash can explain a sighting of `id`, an ID from before it: seen by a place's
    /// first load since, last placed in a place that load gave back and no save has sealed since
    /// (a copy taken from there, a pickup's included, can be the crash's), one the log has no
    /// record of, one whose home no save confirmed and that has not turned up since, or one with
    /// a sighting elsewhere that only the log or a first load showed. Later in the process, once
    /// its place is saved again, a copy of a known ID is no crash's doing, and so is one the log
    /// ended before its last checkpoint.
    fn recovery_ambiguous(&self, id: u64) -> bool {
        self.before_crash(id)
            && !self.compacted(id)
            && (self.restoring
                || self.in_restored_place(id)
                || (!self.carried_only
                    && (self.unrecorded(id)
                        || self.recovered.contains(&id)
                        || self.unsure.contains(&id))))
    }

    /// Whether a place the crash's disk gave back in this process showed `id` at that load, and
    /// no save of it has confirmed it since. Of the crash's doubts, the only one that holds for
    /// two live copies: those are confirmed once both are seen live, unless they came back from
    /// that disk.
    fn in_restored_place(&self, id: u64) -> bool {
        self.before_crash(id) && !self.compacted(id) && self.restored_ids.contains_key(&id)
    }

    /// Whether `id`'s crash doubt is only that a restored place showed it (see
    /// [`Self::recovery_ambiguous`]): that place's save ends it.
    fn only_in_restored_place(&self, id: u64) -> bool {
        self.in_restored_place(id)
            && !self.restoring
            && (self.carried_only
                || !(self.unrecorded(id)
                    || self.recovered.contains(&id)
                    || self.unsure.contains(&id)))
    }

    /// Whether `id` was issued before the crash this process opened after.
    fn before_crash(&self, id: u64) -> bool {
        let id = StackId::from_raw(id);
        self.recovery_bound
            .is_some_and(|bound| id.instance() != self.state.instance || id.seq() <= bound)
    }

    /// Whether the log has no record of `id` at all.
    fn unrecorded(&self, id: u64) -> bool {
        !self.state.active.contains_key(&id)
            && !self.state.terminal.contains_key(&id)
            && !self.state.minted.contains_key(&id)
    }

    /// Whether `id` is this instance's, at or below the last checkpoint's high-water mark, and
    /// the log has no record of it: it ended before that checkpoint, or the log never had it.
    /// A record the crash lost can leave only a later ID unknown.
    fn compacted(&self, id: u64) -> bool {
        let stack = StackId::from_raw(id);
        stack.instance() == self.state.instance
            && stack.seq() <= self.state.checkpoint_high_water
            && self.unrecorded(id)
    }

    /// Whether a copy of `id` in `place`'s data on the disk can be that place's last save: the
    /// save listed it, or, for a place with no save on record, the log last had it there. Of
    /// an ID whose records the crash lost, the save can be newer than all the log kept.
    fn saved_in(&self, id: u64, place: &PlaceKey) -> bool {
        if self.unrecorded(id) && !self.compacted(id) {
            return true;
        }
        match self.state.sealed_places.get(place) {
            Some(saved) => saved.ids.contains(&id),
            None => {
                self.state
                    .active
                    .get(&id)
                    .is_some_and(|entry| &entry.place == place)
                    || self.state.departed.get(&id) == Some(place)
            }
        }
    }

    /// After a crash the world comes back from its last save, and the log can be ahead of it:
    /// a stack whose home no save holds may be anywhere it was since. It is marked missing, so
    /// its next sighting takes the ID in and a later copy collides with that one.
    fn mark_unconfirmed(&mut self) {
        let mut unconfirmed: Vec<_> = (self.state.active.iter())
            .filter(|(id, entry)| {
                entry.missing_since_tick.is_none()
                    && !(self.state.sealed_places.get(&entry.place))
                        .is_some_and(|saved| saved.ids.contains(id))
            })
            .map(|(&id, entry)| (id, entry.clone()))
            .collect();
        unconfirmed.sort_unstable_by_key(|&(id, _)| id);
        let mut records = Vec::new();
        for (id, mut entry) in unconfirmed {
            entry.missing_since_tick = Some(UNCONFIRMED);
            self.recovered.insert(id);
            self.record(0, &mut records, RecordKind::Move { id, entry });
        }
        self.append(Batch::census(0), records);
    }

    fn hold_live(&mut self, tick: u64, records: &mut Vec<RecordKind>, id: u64, post_crash: bool) {
        if id == 0 || post_crash {
            return;
        }
        let held = if self.quarantine {
            &self.state.held
        } else {
            &self.dry_run
        };
        if held.contains(&id) {
            return;
        }
        if held.len() == MAX_HELD {
            if !self.hold_limit_reached {
                log::warn!("anti-dupe quarantine reached its limit of {MAX_HELD} IDs");
                self.hold_limit_reached = true;
            }
            return;
        }
        if self.quarantine {
            self.record(tick, records, RecordKind::Taint(id));
            self.standing_dirty = true;
        } else {
            self.dry_run.insert(id);
        }
    }

    fn alert(
        &mut self,
        tick: u64,
        kind: AlertKind,
        id: u64,
        item: Arc<str>,
        actor: Option<Actor>,
        detail: String,
    ) {
        let post_crash = match kind {
            AlertKind::Resurrection | AlertKind::LocationCollision => self.recovery_ambiguous(id),
            AlertKind::CountInflation => {
                actor.is_none() && self.recovery_bound.is_some() && self.restoring
            }
            _ => false,
        };
        self.alert_with_recovery(tick, kind, id, item, (actor, post_crash), detail);
    }

    fn alert_with_recovery(
        &mut self,
        tick: u64,
        kind: AlertKind,
        id: u64,
        item: Arc<str>,
        (actor, post_crash): (Option<Actor>, bool),
        detail: String,
    ) {
        if post_crash && id != 0 && !self.only_in_restored_place(id) {
            // The same doubt holds the next time it is seen, until a move settles it. A doubt
            // only a restored place gives lasts until that place's save instead.
            self.unsure.insert(id);
        }
        if self.alert_tick != tick {
            self.reported.clear();
            self.alert_tick = tick;
        }
        let tag = match kind {
            AlertKind::Resurrection => 0,
            AlertKind::LocationCollision => 1,
            AlertKind::CountInflation => 2,
            AlertKind::StorageDegraded => 3,
            AlertKind::Velocity => 4,
            _ => return,
        };
        if !self
            .reported
            .insert((tag, id, item.clone(), detail.clone()))
        {
            return;
        }
        if let Some(file) = self.alert_log.as_mut()
            && let Err(err) = writeln!(
                file,
                "tick={tick} kind={kind:?} id={id:#018x} item={item:?} actor={actor:?} post_crash={} detail={detail:?}",
                post_crash
            )
        {
            log::error!("write anti-dupe alert: {err}");
        }
        if !matches!(kind, AlertKind::Velocity | AlertKind::StorageDegraded) {
            self.alert_count = self.alert_count.wrapping_add(1);
        }
        self.alert_counts[usize::from(tag)] += 1;
        let alert = Alert {
            kind,
            tick,
            id: StackId::from_raw(id),
            item,
            actor,
            detail,
            post_crash,
        };
        if self.recent_alerts.len() == 256 {
            self.recent_alerts.pop_front();
        }
        self.recent_alerts.push_back(alert.clone());
        if self.notify || matches!(kind, AlertKind::StorageDegraded) {
            self.alerts.push(alert);
        }
    }

    fn velocity(&mut self, mint: &Minted) {
        for detail in self.velocity.record(mint) {
            self.alert(
                mint.tick,
                AlertKind::Velocity,
                mint.id.raw(),
                mint.item.clone(),
                Some(mint.actor),
                detail,
            );
        }
    }

    fn storage_alerts(&mut self) {
        for detail in self.writer.take_failures() {
            self.alert(
                self.alert_tick,
                AlertKind::StorageDegraded,
                0,
                Arc::from(""),
                None,
                detail,
            );
        }
    }

    fn observe_view<'a>(
        &mut self,
        tick: u64,
        actor: Option<Actor>,
        live: bool,
        held: &'a [Held],
        records: &mut Vec<RecordKind>,
    ) -> View<'a> {
        let mut view = HashMap::with_capacity(held.len());
        for stack in held {
            let id = stack.id.raw();
            let Some(loc) = LocationKey::from_location(stack.at) else {
                continue;
            };
            if stack.max > 0 && stack.count > stack.max {
                self.alert(
                    tick,
                    AlertKind::CountInflation,
                    id,
                    stack.item.clone(),
                    actor,
                    format!("{loc:?} holds {}, max {}", stack.count, stack.max),
                );
            }
            if let Origin::CopyOf(parent) = stack.origin {
                let allowed = matches!(
                    actor,
                    Some(
                        Actor::Server
                            | Actor::Command { .. }
                            | Actor::Player { creative: true, .. }
                    )
                ) || matches!(actor, Some(Actor::Mod))
                    && self.mod_copies == ModCopies::Allow;
                let survival_copy = !allowed
                    && (actor.is_none() || stack.max == 1 || matches!(actor, Some(Actor::Mod)));
                if survival_copy {
                    self.alert(
                        tick,
                        AlertKind::LocationCollision,
                        parent.raw(),
                        stack.item.clone(),
                        actor,
                        format!("unexplained copy at {loc:?}"),
                    );
                }
                // The caller attaches the reserved child ID. A copy still carrying its parent's
                // ID must leave the original ledger entry where it is.
                if (allowed || survival_copy) && parent.same_id(stack.id) {
                    continue;
                }
            }
            if id == 0 || stack.count == 0 {
                continue;
            }
            match view.entry(id) {
                std::collections::hash_map::Entry::Vacant(entry) => {
                    entry.insert((stack, loc));
                }
                std::collections::hash_map::Entry::Occupied(mut entry) => {
                    let (_, first) = *entry.get();
                    if first != loc {
                        let post_crash = if live {
                            self.in_restored_place(id)
                        } else {
                            self.recovery_ambiguous(id)
                        };
                        // Two live copies are held all the same.
                        self.hold_live(tick, records, id, !live && post_crash);
                        self.alert_with_recovery(
                            tick,
                            AlertKind::LocationCollision,
                            id,
                            stack.item.clone(),
                            (actor, post_crash),
                            format!("same view contains {first:?} and {loc:?}"),
                        );
                        if self
                            .state
                            .active
                            .get(&id)
                            .is_some_and(|old| old.home == loc)
                        {
                            entry.insert((stack, loc));
                        }
                    }
                }
            }
        }
        view
    }

    fn claim_reservation(&mut self, seq: u64) -> bool {
        let Some((&start, &end)) = self.reserved.range(..=seq).next_back() else {
            return false;
        };
        if seq >= end {
            return false;
        }
        self.reserved.remove(&start);
        if start < seq {
            self.reserved.insert(start, seq);
        }
        if seq + 1 < end {
            self.reserved.insert(seq + 1, end);
        }
        true
    }

    fn acquire(&mut self, id: StackId, previous_high_water: u64) -> io::Result<bool> {
        if id.instance() != self.state.instance {
            return Ok(true);
        }
        if self.state.minted.contains_key(&id.raw()) {
            return Ok(true);
        }
        if id.seq() == 0 {
            return Ok(false);
        }
        if self.claim_reservation(id.seq()) {
            return Ok(true);
        }
        if id.seq() <= previous_high_water {
            return Ok(false);
        }
        self.allocator.skip_through(id.seq())?;
        Ok(true)
    }

    fn sight(
        &mut self,
        context: &Observation<'_, '_>,
        stack: &Held,
        loc: LocationKey,
        place: PlaceKey,
        records: &mut Vec<RecordKind>,
    ) {
        let id = stack.id.raw();
        let tick = context.tick;
        let actor = context.actor;
        let stamped = self.state.minted.get(&id).map(|m| (m.source, m.actor));
        let mod_held = self
            .state
            .active
            .get(&id)
            .is_some_and(ActiveEntry::mod_held);
        let stale = stamped.is_none()
            && matches!(stack.origin, Origin::Kept)
            && ((context.loading && mod_held)
                || (context.stored
                    && self.state.active.get(&id).is_none_or(|entry| {
                        let restored_player_vehicle = entry.home == loc
                            && matches!(
                                entry.home,
                                LocationKey::Entity(..) | LocationKey::Nested(..)
                            )
                            && matches!(entry.place, PlaceKey::Player(_))
                            && matches!(place, PlaceKey::EntityChunk(..));
                        !restored_player_vehicle && (entry.place != place || entry.missed())
                    })
                    && self.state.sealed_places.get(&place).map_or_else(
                        || self.state.departed.get(&id) == Some(&place),
                        |saved| !saved.ids.contains(&id),
                    )));
        let terminal = self.state.terminal.contains_key(&id);
        // After a crash, a place's first load can bring back what the log has since ended or
        // moved: the world is older than the log. A copy that place's last save held is the
        // only one the ledger can know of, so the ID is taken back in, and a later copy
        // collides with it. One the save did not hold did not come from the crash.
        // A checkpoint only compacts the log: an ID it dropped after it ended still comes back,
        // as before the checkpoint, with a save on record that lists it.
        let rollback = context.restored
            && (self.recovery_ambiguous(id) || self.compacted(id))
            && self.saved_in(id, &place);
        let by_crash = rollback || self.recovery_ambiguous(id);
        let resurrected = terminal || stale;
        if resurrected {
            self.hold_live(tick, records, id, by_crash);
            let detail = if terminal {
                format!("{loc:?} contains a terminal ID")
            } else if mod_held {
                format!("{loc:?} reloaded in {place:?} while held by a mod")
            } else {
                format!("{loc:?} reloaded in {place:?} after a save without this ID")
            };
            self.alert_with_recovery(
                tick,
                AlertKind::Resurrection,
                id,
                stack.item.clone(),
                (actor, by_crash),
                detail,
            );
            if !rollback {
                return;
            }
        }
        let mut entry = ActiveEntry {
            item: stack.item.clone(),
            count: stack.count,
            home: loc,
            place,
            parent: match stack.origin {
                Origin::CopyOf(parent) => parent.raw(),
                _ => 0,
            },
            missing_since_tick: None,
        };
        if let Some(old) = self.state.active.get(&id) {
            entry.parent = old.parent;
            if old == &entry {
                if context.restored {
                    // The crash's last save holds it where the log does: no doubt is left.
                    self.unsure.remove(&id);
                }
                return;
            }
            // A matching before slot proves a move even when a saved copy of that place exists.
            // Entity/nested transactions can also refine a provisional place on their first census.
            let proven = context.before.iter().any(|before| {
                before.id.raw() == id && LocationKey::from_location(before.at) == Some(old.home)
            });
            let (from, elsewhere) = (old.home, old.place != entry.place);
            let adopted = old.missing_since_tick.is_some() && !proven && !resurrected;
            if old.home != loc && elsewhere && !proven {
                if self
                    .state
                    .sealed_places
                    .get(&old.place)
                    .is_some_and(|saved| saved.sealed && saved.ids.contains(&id))
                {
                    let detail = format!("{loc:?} conflicts with sealed home {:?}", old.home);
                    // A mod's own store outlives a crash, and the home's save does not: what it
                    // gives back can be a stack it took after that save, in records the crash
                    // lost. Until the home loads, the log's seal can be the stale one.
                    let mod_write = matches!(actor, Some(Actor::Mod))
                        || matches!(context.cause, Some(Cause::ModWrite));
                    // It is tagged, and held all the same: an operator can release it.
                    let ambiguous = self.recovery_ambiguous(id);
                    let post_crash = ambiguous
                        || (mod_write
                            && self.before_crash(id)
                            && self.to_restore.contains_key(&old.place));
                    self.hold_live(tick, records, id, ambiguous);
                    self.alert_with_recovery(
                        tick,
                        AlertKind::LocationCollision,
                        id,
                        stack.item.clone(),
                        (actor, post_crash),
                        detail,
                    );
                    return;
                }
                if old.missing_since_tick.is_none() {
                    if !self
                        .state
                        .pending_collisions
                        .get(&id)
                        .is_some_and(|pending| {
                            pending.iter().any(|sight| {
                                sight.candidate == entry && (sight.live || context.loading)
                            })
                        })
                    {
                        if self.restoring {
                            // The copy may be the crash's: see `recovery_ambiguous`.
                            self.unsure.insert(id);
                        }
                        self.record(
                            tick,
                            records,
                            RecordKind::Pending {
                                id,
                                sight: PendingCollision {
                                    candidate: entry,
                                    actor,
                                    live: !context.loading,
                                },
                            },
                        );
                    }
                    return;
                }
            }
            if self.recovered.remove(&id) && adopted && elsewhere {
                self.alert_with_recovery(
                    tick,
                    AlertKind::LocationCollision,
                    id,
                    stack.item.clone(),
                    (actor, true),
                    format!("{loc:?} found after a crash; no save held its home {from:?}"),
                );
            }
            self.record(tick, records, RecordKind::Move { id, entry });
            return;
        }
        match self.acquire(stack.id, context.previous_high_water) {
            Ok(true) => {}
            Ok(false) => {
                if !resurrected {
                    let key = (id, stack.item.clone(), loc, by_crash);
                    if !self.unknown_reported.contains(&key) {
                        if self.unknown_reported.len() < MAX_HELD {
                            self.unknown_reported.insert(key);
                        }
                        self.hold_live(tick, records, id, by_crash);
                        self.alert_with_recovery(
                            tick,
                            AlertKind::Resurrection,
                            id,
                            stack.item.clone(),
                            (actor, by_crash),
                            format!("{loc:?} contains an unknown previously observed ID"),
                        );
                    }
                }
                if !rollback {
                    return;
                }
            }
            Err(err) => {
                log::error!("persist anti-dupe ID bound: {err}");
                return;
            }
        }
        let (source, actor) = stamped.map_or_else(
            || {
                let source = if matches!(stack.origin, Origin::Fresh)
                    && !matches!(context.mint, MintSource::Unattributed)
                {
                    context.mint
                } else {
                    mint_source(stack.origin, actor, context.cause)
                };
                (source, actor)
            },
            |(source, actor)| (source, Some(actor)),
        );
        let record = if entry.parent != 0
            && stack.max > 1
            && context.before.iter().any(|before| {
                before.id.raw() == entry.parent
                    && before.item == entry.item
                    && context.view.get(&entry.parent).is_some_and(|(after, _)| {
                        before.count.checked_sub(after.count) == Some(entry.count)
                    })
            }) {
            RecordKind::Split {
                id,
                entry,
                source,
                actor,
            }
        } else {
            RecordKind::Mint {
                id,
                entry,
                source,
                actor,
            }
        };
        self.record(tick, records, record);
    }

    fn reconcile(
        &mut self,
        tick: u64,
        place: &PlaceKey,
        view: &View<'_>,
        live: bool,
        records: &mut Vec<RecordKind>,
    ) {
        let obsolete: Vec<_> = self
            .state
            .candidates
            .get(place)
            .into_iter()
            .flat_map(|candidates| {
                candidates
                    .iter()
                    .filter(|id| !view.contains_key(id))
                    .copied()
            })
            .collect();
        for id in obsolete {
            self.record(
                tick,
                records,
                RecordKind::ClearCandidate {
                    id,
                    place: place.clone(),
                },
            );
        }
        let Some(home) = self.state.homes.get(place) else {
            return;
        };
        let resolving: Vec<_> = home
            .iter()
            .filter_map(|id| {
                self.state
                    .pending_collisions
                    .get(id)
                    .map(|sights| (*id, sights.clone()))
            })
            .collect();
        for (id, mut sights) in resolving {
            self.record(tick, records, RecordKind::ClearPending { id });
            if let Some(&(_, loc)) = view.get(&id) {
                if let Some(matched) = sights.iter().position(|sight| sight.candidate.home == loc) {
                    // The previous home is gone and the only sighting of `id` in `place` is this
                    // candidate itself (e.g. same-EntityChunk mob death drop -> ItemEntity):
                    // promote it cleanly into `place` instead of firing a false LocationCollision.
                    let mut promoted = sights.remove(matched);
                    promoted.candidate.place = place.clone();
                    self.record(
                        tick,
                        records,
                        RecordKind::Move {
                            id,
                            entry: promoted.candidate,
                        },
                    );
                }
                if !sights.is_empty() {
                    let home = self.state.active[&id].home;
                    let unsure = self.recovery_ambiguous(id);
                    for sight in sights {
                        let both_live = live && sight.live;
                        let post_crash = if both_live {
                            self.in_restored_place(id)
                        } else {
                            unsure
                        };
                        // Two live copies are held all the same.
                        self.hold_live(tick, records, id, !both_live && post_crash);
                        self.alert_with_recovery(
                            tick,
                            AlertKind::LocationCollision,
                            id,
                            sight.candidate.item,
                            (sight.actor, post_crash),
                            format!("{home:?} and {:?} both hold the ID", sight.candidate.home),
                        );
                    }
                }
            } else {
                let first = sights.remove(0);
                self.record(
                    tick,
                    records,
                    RecordKind::Move {
                        id,
                        entry: first.candidate,
                    },
                );
                for sight in sights {
                    self.record(tick, records, RecordKind::Pending { id, sight });
                }
            }
        }
    }

    fn save(&mut self, shutdown: bool) {
        if self.stopped {
            return;
        }
        let started = Instant::now();
        self.retire_lost();
        self.collect_checkpoint();
        self.ship_with(true);
        // Before the checkpoint: the check then waits for nothing the save's barrier doesn't.
        #[cfg(test)]
        self.assert_shadow();
        // A checkpoint makes the crash's doubt durable before it replaces the store, on the
        // writer's thread: see `wal::bind_checkpoint`.
        let (bound, to_restore) = (self.recovery_bound, &self.to_restore);
        let saved = self.writer.save_with(&mut self.state, shutdown, || {
            Some(crash_doubt(bound, to_restore))
        });
        if !shutdown {
            self.note_save(started.elapsed());
        }
        match saved {
            // The shutdown's checkpoint wrote the crash's doubt before it answered: a shutdown
            // marked clean without it would forget it, while one left unclean (the checkpoint
            // failed) recomputes it on the next start.
            Ok(()) if shutdown => {
                if let Err(err) = self.allocator.clean_shutdown() {
                    log::error!("mark anti-dupe shutdown clean: {err}");
                }
            }
            Ok(()) => {}
            Err(err) if !self.writer.is_degraded() => log::error!("flush anti-dupe ledger: {err}"),
            Err(_) => {}
        }
        self.stopped = shutdown;
    }

    /// Records how long a save held the server thread, and warns of one over [`SLOW_SAVE`].
    fn note_save(&mut self, held: std::time::Duration) {
        self.last_save_held = held;
        self.writer.note_save(held);
        if held <= SLOW_SAVE {
            return;
        }
        self.slow_saves += 1;
        self.last_slow_save = Some((held, self.last_tick));
        let state = &self.state;
        let checkpoint = match self.writer.last_save_full() {
            None => "none",
            Some(false) => "shadow",
            Some(true) => "full copy",
        };
        log::warn!(
            "anti-dupe save held the server thread {} ms (over {} ms): active={} missing={} \
             terminal={} minted={} sealed places={} pending collisions={} places to restore={} \
             checkpoint={checkpoint}",
            held.as_millis(),
            SLOW_SAVE.as_millis(),
            state.active.len(),
            state.missed_count(),
            state.terminal.len(),
            state.minted.len(),
            state.sealed_places.len(),
            state.pending_collisions.len(),
            self.to_restore.len(),
        );
    }

    /// Checks that the writer's shadow is the ledger's state, at each save of every test: unless
    /// the writer refused records (it is degraded until a checkpoint sends it the whole state) or
    /// some wait to be sent. It sends nothing itself, so a test runs as it would without it.
    #[cfg(test)]
    fn assert_shadow(&mut self) {
        if std::thread::panicking()
            || self.stopped
            || self.writer.held_by_test()
            || self.state.active.len() + self.state.terminal.len() > 200_000
        {
            return;
        }
        if self.writer.is_degraded() || !self.unsent.is_empty() {
            return;
        }
        let Some(shadow) = self.writer.peek() else {
            return;
        };
        if let Err(diff) = self.state.same_as(&shadow) {
            panic!("the writer's shadow is not the ledger's state: {diff}");
        }
    }

    /// Retires IDs whose last confirmed home stopped showing them [`LOST_AFTER`] ticks ago and
    /// that no place has shown since. An ID that comes back later is a Resurrection, as for any
    /// other ended ID.
    fn retire_lost(&mut self) {
        let now = self.last_tick;
        let Some(cutoff) = now.checked_sub(LOST_AFTER) else {
            return;
        };
        // Ticks count from 0 in each process: a miss ahead of the clock (`since > now`) is an
        // earlier run's, missing at least since this one began.
        let lost: Vec<u64> = self
            .state
            .lost
            .range(..=(cutoff, u64::MAX))
            .chain(self.state.lost.range((
                std::ops::Bound::Excluded((now, u64::MAX)),
                std::ops::Bound::Unbounded,
            )))
            .map(|&(_, id)| id)
            .collect();
        if lost.is_empty() {
            return;
        }
        let mut records = Vec::with_capacity(lost.len());
        for &id in &lost {
            self.record(now, &mut records, RecordKind::Retire { id });
        }
        log::info!(
            "anti-dupe: retired {} IDs no save has shown holding for an hour",
            lost.len()
        );
        self.retired_lost += lost.len() as u64;
        let batch = Batch {
            tick: now,
            actor: Some(Actor::Server),
            cause: Some(Cause::Destroy(horizon_core::provenance::Destroy::Despawn)),
            mint: MintSource::Unattributed,
        };
        self.append(batch, records);
    }

    fn append(&mut self, batch: Batch, records: Vec<RecordKind>) {
        if records.is_empty() {
            return;
        }
        if (self.unsent.last()).is_some_and(|last| last.batch.tick != batch.tick) {
            self.ship();
        }
        self.unsent_records += records.len();
        let queued = wal::Queued::now(batch, records);
        self.unsent_bytes += queued.bytes();
        self.unsent.push(queued);
    }

    /// Sends the batches made so far to the writer as one piece of work, once a tick or before
    /// anything else reaches it: a tick can make more batches than the writer's queue holds.
    /// A full queue (the writer behind on a sync the disk stalls) leaves them here, to go with
    /// the next ones, while what waits for the writer stays under `MAX_PENDING_BYTES`.
    fn ship(&mut self) {
        self.ship_with(false);
    }

    /// [`Self::ship`]; with `wait`, it waits for room in the queue instead: a save's barrier and
    /// an operator's durable write must come after them in the log.
    fn ship_with(&mut self, wait: bool) {
        if self.unsent.is_empty() {
            return;
        }
        let pending = self.unsent_bytes + self.writer.queued_bytes();
        self.pending_peak = self.pending_peak.max(pending);
        if !wait && pending > self.pending_cap {
            // The writer reports it once, then refuses batches until a checkpoint captures the
            // current state. A save waits instead: its barrier comes after them.
            self.writer.overflow(self.unsent_records, pending);
            self.unsent.clear();
            self.unsent_records = 0;
            self.unsent_bytes = 0;
            return;
        }
        let batches = std::mem::take(&mut self.unsent);
        let Some(back) = self.writer.offer_batches(batches, wait) else {
            self.unsent_records = 0;
            self.unsent_bytes = 0;
            return;
        };
        self.held_back_peak = self.held_back_peak.max(self.unsent_records);
        self.unsent = back;
    }
}

type View<'a> = HashMap<u64, (&'a Held, LocationKey)>;

struct Observation<'a, 'b> {
    tick: u64,
    actor: Option<Actor>,
    cause: Option<Cause>,
    mint: MintSource,
    before: &'a [Held],
    view: &'b View<'a>,
    loading: bool,
    /// The view is of a place that comes back from storage, where a stale copy can be.
    stored: bool,
    /// After a crash, the view is the first this process has of a place loaded from the disk.
    restored: bool,
    previous_high_water: u64,
}

fn mint_source(origin: Origin, actor: Option<Actor>, cause: Option<Cause>) -> MintSource {
    match (origin, actor, cause) {
        (Origin::CopyOf(_), Some(Actor::Mod), _) => MintSource::Mod,
        (Origin::CopyOf(_), _, _) => MintSource::Copy,
        (Origin::Kept, _, _) => MintSource::Adopted,
        (_, Some(Actor::Player { creative: true, .. }), _) => MintSource::Creative,
        (_, Some(Actor::Command { .. }), _) | (_, _, Some(Cause::Command)) => MintSource::Command,
        (_, _, Some(Cause::Click { menu, .. })) => MintSource::Menu(menu),
        (_, Some(Actor::Mod), _) | (_, _, Some(Cause::ModWrite)) => MintSource::Mod,
        _ => MintSource::Unattributed,
    }
}

fn transaction_place(state: &State, view: &View<'_>, id: u64, mut loc: LocationKey) -> PlaceKey {
    // Follow parents in the after view first so a moved container carries its nested stacks.
    for _ in 0..view.len() {
        if let LocationKey::Nested(parent, _) = loc
            && let Some((_, parent_loc)) = view.get(&parent)
            && loc != *parent_loc
        {
            loc = *parent_loc;
        } else {
            break;
        }
    }
    let place = loc.place();
    if let LocationKey::Nested(parent, _) = loc
        && let Some(parent) = state.active.get(&parent)
    {
        return parent.place.clone();
    }
    if place.provisional()
        && let Some(old) = state.active.get(&id)
        && old.home.place() == place
    {
        return old.place.clone();
    }
    place
}

impl Sink for Ledger {
    fn policy(&self) -> Policy {
        let mut policy = Policy::default();
        policy.track_stackables = self.config.track == Track::All;
        policy.watched = self.watched.clone();
        policy.quarantine = self.config.mode == Mode::Quarantine;
        policy.mint_items = self.mint_items.clone();
        policy
    }

    fn reserve(&self, count: u32) -> Range<u64> {
        let mut inner = self.inner.lock().unwrap();
        if inner.stopped || count == 0 {
            return 0..0;
        }
        match inner.allocator.reserve(count) {
            Ok(range) => {
                let start = StackId::from_raw(range.start).seq();
                let end = start + u64::from(count);
                if let Some((&previous, &previous_end)) = inner.reserved.last_key_value()
                    && previous_end == start
                {
                    inner.reserved.insert(previous, end);
                } else {
                    inner.reserved.insert(start, end);
                }
                range
            }
            Err(err) => {
                log::error!("reserve anti-dupe IDs: {err}");
                0..0
            }
        }
    }

    fn transaction(&self, t: &Transaction<'_>) -> Verdict {
        let mut inner = self.inner.lock().unwrap();
        if inner.stopped {
            return Verdict::Allow;
        }
        inner.last_tick = inner.last_tick.max(t.tick);
        let alerts_before = inner.alert_count;
        if t.closed
            && matches!(
                t.actor,
                Actor::Player {
                    creative: false,
                    ..
                }
            )
        {
            let mut counts = HashMap::<&str, i64>::new();
            for stack in t.before {
                *counts.entry(&stack.item).or_default() -= i64::from(stack.count);
            }
            for stack in t.after {
                *counts.entry(&stack.item).or_default() += i64::from(stack.count);
            }
            for (item, delta) in counts {
                if delta > 0 {
                    inner.alert(
                        t.tick,
                        AlertKind::CountInflation,
                        0,
                        Arc::from(item),
                        Some(t.actor),
                        format!(
                            "{:?} closed {:?} transaction gained {delta}",
                            t.actor, t.cause
                        ),
                    );
                }
            }
        }
        let mut records = Vec::new();
        let view = inner.observe_view(t.tick, Some(t.actor), true, t.after, &mut records);
        let context = Observation {
            tick: t.tick,
            actor: Some(t.actor),
            cause: Some(t.cause),
            mint: t.mint,
            before: t.before,
            view: &view,
            loading: false,
            stored: false,
            restored: false,
            previous_high_water: inner.state.high_water_seq,
        };
        for before in t.before {
            let id = before.id.raw();
            let Some(sights) = inner.state.pending_collisions.get(&id) else {
                continue;
            };
            let Some(home) = LocationKey::from_location(before.at) else {
                continue;
            };
            let obsolete = if view.get(&id).is_some_and(|(_, after)| *after == home) {
                None
            } else {
                sights
                    .iter()
                    .find(|sight| sight.candidate.home == home)
                    .map(|sight| sight.candidate.place.clone())
            };
            if let Some(place) = obsolete {
                inner.record(
                    t.tick,
                    &mut records,
                    RecordKind::ClearCandidate { id, place },
                );
            }
        }
        for (&id, &(stack, loc)) in &view {
            let place = transaction_place(&inner.state, &view, id, loc);
            inner.sight(&context, stack, loc, place, &mut records);
        }
        for stack in t
            .destroyed
            .iter()
            .chain(t.before.iter().filter(|_| t.closed))
        {
            let id = stack.id.raw();
            if id == 0 || view.contains_key(&id) || inner.state.terminal.contains_key(&id) {
                continue;
            }
            if let Some(home) = inner.state.active.get(&id) {
                if LocationKey::from_location(stack.at) != Some(home.home) {
                    continue;
                }
            } else {
                match inner.acquire(stack.id, context.previous_high_water) {
                    Ok(true) => {}
                    Ok(false) => continue,
                    Err(err) => {
                        log::error!("persist anti-dupe ID bound: {err}");
                        continue;
                    }
                }
            }
            let into = t.before.iter().find_map(|other| {
                let (after, _) = view.get(&other.id.raw())?;
                (stack.item == other.item
                    && after.count.checked_sub(other.count) == Some(stack.count))
                .then_some(after.id.raw())
            });
            let record = if t.destroyed.iter().any(|stack| stack.id.raw() == id) {
                RecordKind::Consume { id }
            } else if let Some(into) = into {
                RecordKind::Merge { id, into }
            } else {
                RecordKind::Retire { id }
            };
            inner.record(t.tick, &mut records, record);
        }
        let reconcile_player = match (t.actor, t.cause, t.player_view) {
            (Actor::Player { uuid, .. }, Cause::Tick, _) if t.before.is_empty() => {
                Some((uuid, false))
            }
            (Actor::Mod, Cause::ModWrite, Some(uuid)) => Some((uuid, true)),
            _ => None,
        };
        if let Some((uuid, by_mod)) = reconcile_player {
            let place = PlaceKey::Player(uuid);
            inner.reconcile(t.tick, &place, &view, true, &mut records);
            let missing: Vec<_> = inner
                .state
                .homes
                .get(&place)
                .into_iter()
                .flat_map(|home| home.iter().filter(|id| !view.contains_key(id)))
                .filter_map(|&id| {
                    let mut entry = inner.state.active[&id].clone();
                    if entry.missed() || entry.mod_held() {
                        return None;
                    }
                    entry.missing_since_tick = Some(if by_mod { MOD_HELD } else { t.tick });
                    Some(RecordKind::Move { id, entry })
                })
                .collect();
            for record in missing {
                inner.record(t.tick, &mut records, record);
            }
        }
        let batch = Batch::transaction(t);
        if matches!(
            t.mint,
            MintSource::Craft | MintSource::Smelt | MintSource::Trade
        ) {
            let mut gains = BTreeMap::<&str, (i64, Option<&Held>)>::new();
            for stack in t.before {
                gains.entry(&stack.item).or_default().0 -= i64::from(stack.count);
            }
            for stack in t.after {
                let (gain, sample) = gains.entry(&stack.item).or_default();
                *gain += i64::from(stack.count);
                if sample.is_none() || matches!(stack.at, Location::PlayerSlot { .. }) {
                    *sample = Some(stack);
                }
            }
            for (_, (gain, sample)) in gains {
                if gain > 0
                    && let Some(stack) = sample
                    && (stack.id.is_tracked() || self.mint_items.binary_search(&stack.item).is_ok())
                {
                    let minted = Minted {
                        tick: t.tick,
                        id: StackId::NONE,
                        item: stack.item.clone(),
                        count: gain.min(i64::from(u32::MAX)) as u32,
                        source: t.mint,
                        actor: t.actor,
                        at: stack.at,
                    };
                    if !matches!(t.actor, Actor::Player { creative: true, .. }) {
                        inner.velocity(&minted);
                    }
                    records.push(RecordKind::Minted(minted));
                }
            }
        }
        inner.append(batch, records);
        if inner.alert_count > alerts_before {
            Verdict::Flag
        } else {
            Verdict::Allow
        }
    }

    fn census(&self, c: &Census<'_>) {
        self.observe_census(c, None);
    }

    fn census_vehicle_restore(&self, c: &Census<'_>, player: u128, imported: &[Held]) {
        self.observe_census(c, Some((player, imported)));
    }

    fn alerts(&self, out: &mut Vec<Alert>) {
        let mut inner = self.inner.lock().unwrap();
        inner.collect_checkpoint();
        inner.ship();
        inner.storage_alerts();
        out.append(&mut inner.alerts);
    }

    fn minted(&self, minted: &Minted) {
        if minted.count == 0 || LocationKey::from_location(minted.at).is_none() {
            return;
        }
        let mut inner = self.inner.lock().unwrap();
        if inner.stopped {
            return;
        }
        if minted.id.is_tracked() {
            if inner.state.active.contains_key(&minted.id.raw())
                || inner.state.minted.contains_key(&minted.id.raw())
                || inner.state.terminal.contains_key(&minted.id.raw())
            {
                return;
            }
            let high_water = inner.state.high_water_seq;
            match inner.acquire(minted.id, high_water) {
                Ok(true) => {}
                Ok(false) => return,
                Err(err) => {
                    log::error!("persist anti-dupe minted ID bound: {err}");
                    return;
                }
            }
        }
        let mut records = Vec::new();
        inner.record(
            minted.tick,
            &mut records,
            RecordKind::Minted(minted.clone()),
        );
        inner.append(Batch::minted(minted), records);
        inner.velocity(minted);
    }

    fn query(&self, ticket: u64, query: &Query) -> Report {
        let mut inner = self.inner.lock().unwrap();
        inner.ship();
        match *query {
            Query::Status => {
                inner.storage_alerts();
                // Missing: a census of the stack's home missed it. Apart from those, the IDs an
                // unclean open found no save confirming (UNCONFIRMED), which by design stay
                // marked until next seen; counted as missing they read like mass loss.
                let mut missing = BTreeMap::<&str, usize>::new();
                let mut unconfirmed = 0usize;
                let mut mod_held = 0usize;
                for entry in inner.state.active.values() {
                    match entry.missing_since_tick {
                        Some(UNCONFIRMED) => unconfirmed += 1,
                        Some(MOD_HELD) => mod_held += 1,
                        Some(_) => *missing.entry(entry.item.as_ref()).or_default() += 1,
                        None => {}
                    }
                }
                let missing_count: usize = missing.values().sum();
                let (segments, history_bytes) = self.history.stats();
                let mut lines = vec![format!(
                    "active={} missing={} terminal={} unsighted minted={} WAL={} bytes history={} bytes ({} segments) degraded={}",
                    inner.state.active.len() - missing_count - unconfirmed - mod_held,
                    missing_count,
                    inner.state.terminal.len(),
                    inner.state.minted.len(),
                    inner.writer.wal_bytes(),
                    history_bytes,
                    segments,
                    inner.writer.is_degraded()
                )];
                let label = if self.config.mode == Mode::Quarantine {
                    "quarantined"
                } else {
                    "would quarantine"
                };
                let count = if inner.quarantine {
                    inner.state.held.len()
                } else {
                    inner.dry_run.len()
                };
                lines.push(format!("{label} {count}"));
                lines.push(format!(
                    "writer queue peak {}/{} appends, held back peak {} records, waiting peak \
                     {} of {} KiB",
                    inner.writer.queue_peak(),
                    wal::QUEUE,
                    inner.held_back_peak,
                    inner.pending_peak >> 10,
                    inner.pending_cap >> 10
                ));
                if inner.retired_lost > 0 {
                    lines.push(format!(
                        "retired {} IDs no save showed holding for an hour",
                        inner.retired_lost
                    ));
                }
                let (save_peak, checkpoint) = inner.writer.save_costs();
                lines.push(match checkpoint {
                    Some(c) if c.full => format!(
                        "saves held the server thread up to {} ms; last checkpoint: state \
                         copied in {} ms, written in {} ms ({} KiB)",
                        save_peak.as_millis(),
                        c.copy.as_millis(),
                        c.write.as_millis(),
                        c.bytes >> 10
                    ),
                    Some(c) => format!(
                        "saves held the server thread up to {} ms; last checkpoint: the \
                         writer's shadow, written in {} ms ({} KiB)",
                        save_peak.as_millis(),
                        c.write.as_millis(),
                        c.bytes >> 10
                    ),
                    None => format!(
                        "saves held the server thread up to {} ms; no checkpoint yet",
                        save_peak.as_millis()
                    ),
                });
                lines.push(match inner.last_slow_save {
                    Some((held, tick)) => format!(
                        "saves over {} ms: {} (last {} ms at tick {tick})",
                        SLOW_SAVE.as_millis(),
                        inner.slow_saves,
                        held.as_millis()
                    ),
                    None => format!("saves over {} ms: 0", SLOW_SAVE.as_millis()),
                });
                if unconfirmed > 0 {
                    lines.push(format!(
                        "unconfirmed at crash: {unconfirmed} (no save confirmed where they were \
                         before the crash; each is placed again when next seen, not lost)"
                    ));
                }
                if inner.hold_limit_reached {
                    lines.push(format!("Quarantine capacity reached ({MAX_HELD} IDs)."));
                }
                let [resurrection, collision, inflation, storage, velocity] = inner.alert_counts;
                lines.push(format!("alerts: Resurrection={resurrection} LocationCollision={collision} CountInflation={inflation} StorageDegraded={storage} Velocity={velocity}"));
                let mut missing: Vec<_> = missing.into_iter().collect();
                missing.sort_by(|(a, x), (b, y)| y.cmp(x).then_with(|| a.cmp(b)));
                lines.extend(
                    missing
                        .into_iter()
                        .take(5)
                        .map(|(item, count)| format!("missing {item}: {count}")),
                );
                lines.extend(inner.velocity.top());
                Report { lines, done: true }
            }
            Query::Alerts { limit } => {
                inner.storage_alerts();
                let lines = inner
                    .recent_alerts
                    .iter()
                    .rev()
                    .take(limit.min(256))
                    .map(|a| {
                        format!(
                            "{:?} {:#018x} {} tick={} actor={:?} post_crash={}: {}",
                            a.kind,
                            a.id.raw(),
                            a.item,
                            a.tick,
                            a.actor,
                            a.post_crash,
                            a.detail
                        )
                    })
                    .collect();
                Report { lines, done: true }
            }
            Query::Quarantine(_) | Query::Release(_) => Report {
                lines: vec!["An authenticated operator is required for quarantine changes.".into()],
                done: true,
            },
            Query::Trace(id) => {
                let id = id.raw();
                let mut lines = if let Some(entry) = inner.state.active.get(&id) {
                    vec![format!(
                        "{id:#018x} item={} count={} home={:?} place={:?} parent={:#018x} missing={:?} mint_source={:?}",
                        entry.item,
                        entry.count,
                        entry.home,
                        entry.place,
                        entry.parent,
                        entry.missing_since_tick,
                        inner.state.sources.get(&id)
                    )]
                } else if let Some(minted) = inner.state.minted.get(&id) {
                    vec![format!("{id:#018x} unsighted mint {minted:?}")]
                } else {
                    vec![format!("{id:#018x} has no live entry.")]
                };
                let mut parents = Vec::new();
                let mut current = id;
                for _ in 0..16 {
                    let Some(parent) = inner
                        .state
                        .active
                        .get(&current)
                        .map(|entry| entry.parent)
                        .filter(|&parent| parent != 0)
                    else {
                        break;
                    };
                    parents.push((current, parent));
                    current = parent;
                }
                let children = inner
                    .state
                    .children
                    .get(&id)
                    .into_iter()
                    .flatten()
                    .copied()
                    .take(wal::TRACE_CHILDREN + 1)
                    .collect();
                let queued = !inner.stopped
                    && inner.writer.trace(wal::TraceRequest {
                        ticket,
                        id,
                        parents,
                        children,
                    });
                if !queued && !inner.stopped {
                    lines.push("Anti-dupe history queries are busy. Retry shortly.".into());
                }
                wal::trace_summary(lines, !queued)
            }
            _ => Report {
                lines: vec!["Unsupported anti-dupe query.".into()],
                done: true,
            },
        }
    }

    fn query_as(&self, ticket: u64, query: &Query, tick: u64, actor: Actor) -> Report {
        let (id, held) = match *query {
            Query::Quarantine(id) => (id.raw(), true),
            Query::Release(id) => (id.raw(), false),
            _ => return self.query(ticket, query),
        };
        let mut inner = self.inner.lock().unwrap();
        let exists = inner.state.held.contains(&id);
        let line = if !inner.quarantine {
            "Quarantine mode is disabled.".into()
        } else if !held && !exists {
            format!("{id:#018x} not held.")
        } else if held && exists {
            format!("{id:#018x} already held.")
        } else if held && StackId::from_raw(id).seq() == 0 {
            format!("{id:#018x} is not a valid issued ID.")
        } else if held
            && !inner.state.active.contains_key(&id)
            && !inner.state.minted.contains_key(&id)
            && !inner.state.terminal.contains_key(&id)
        {
            format!("{id:#018x} is not a known issued ID.")
        } else if held && inner.state.held.len() == MAX_HELD {
            inner.hold_limit_reached = true;
            format!("Quarantine capacity reached ({MAX_HELD} IDs).")
        } else if inner.stopped || inner.writer.is_degraded() {
            "Anti-dupe storage is unavailable.".into()
        } else {
            let record = if held {
                RecordKind::Taint(id)
            } else {
                RecordKind::Release(id)
            };
            let batch = Batch {
                actor: Some(actor),
                cause: Some(Cause::Command),
                ..Batch::census(tick)
            };
            // After the checks, which read the state, not the log: the write waits for the
            // batches before it and for room in the queue, as a save does.
            inner.ship_with(true);
            match inner.writer.append_durable(batch, record) {
                Ok(()) => {
                    inner.state.apply(
                        tick,
                        &if held {
                            RecordKind::Taint(id)
                        } else {
                            RecordKind::Release(id)
                        },
                    );
                    inner.standing_dirty = true;
                    let action = if held { "held" } else { "released" };
                    format!("{id:#018x} {action}.")
                }
                Err(err) => format!("Quarantine change could not be saved: {err}"),
            }
        };
        Report {
            lines: vec![line],
            done: true,
        }
    }

    fn live_at(&self, id: StackId, at: Location) -> bool {
        let inner = self.inner.lock().unwrap();
        !inner.stopped
            && LocationKey::from_location(at).is_some_and(|home| {
                (inner.state.active.get(&id.raw())).is_some_and(|entry| entry.home == home)
            })
    }

    fn standing(&self, out: &mut Vec<(StackId, bool)>) {
        let mut inner = self.inner.lock().unwrap();
        if !inner.quarantine || !inner.standing_dirty {
            return;
        }
        out.extend(
            inner
                .state
                .held
                .difference(&inner.published_held)
                .map(|&id| (StackId::from_raw(id), true)),
        );
        out.extend(
            inner
                .published_held
                .difference(&inner.state.held)
                .map(|&id| (StackId::from_raw(id), false)),
        );
        inner.published_held = inner.state.held.clone();
        inner.standing_dirty = false;
    }

    fn reports(&self, out: &mut Vec<(u64, Report)>) {
        self.history.reports(out);
    }

    fn alert_level(&self) -> u8 {
        self.config.alert_level
    }

    fn flush(&self, why: Flush) {
        let mut inner = self.inner.lock().unwrap();
        match why {
            Flush::Periodic => {}
            Flush::Save => inner.save(false),
            Flush::Shutdown => inner.save(true),
            _ => {}
        }
    }

    fn last_checkpoint_write(&self) -> Option<std::time::Duration> {
        let inner = self.inner.lock().unwrap();
        inner.writer.save_costs().1.map(|cost| cost.write)
    }
}

impl Ledger {
    fn watched_counts(&self, held: &[Held], by_entity: bool) -> (WatchedCounts, VehicleCounts) {
        // A zero records that the sealed view covered this item. A missing
        // key in a previous seal has no baseline, including legacy counts.
        let mut counts: WatchedCounts =
            self.watched.iter().cloned().map(|item| (item, 0)).collect();
        let mut vehicles = VehicleCounts::new();
        let roots: HashMap<_, _> = held
            .iter()
            .filter(|stack| by_entity && stack.id.is_tracked())
            .map(|stack| (stack.id.raw(), stack.at))
            .collect();
        for stack in held {
            if stack.max <= 1 {
                continue;
            }
            let Some(total) = counts.get_mut(&stack.item) else {
                continue;
            };
            *total += u64::from(stack.count);
            if by_entity {
                let mut location = stack.at;
                for _ in 0..roots.len() {
                    let Location::Nested { within, .. } = location else {
                        break;
                    };
                    let Some(&parent) = roots.get(&within.raw()) else {
                        break;
                    };
                    location = parent;
                }
                if let Location::Entity { uuid, .. } = location {
                    *vehicles
                        .entry(uuid)
                        .or_default()
                        .entry(stack.item.clone())
                        .or_default() += u64::from(stack.count);
                }
            }
        }
        (counts, vehicles)
    }

    fn observe_census(&self, c: &Census<'_>, restore: Option<(u128, &[Held])>) {
        let Some(place) = PlaceKey::from_place(c.place) else {
            return;
        };
        let mut inner = self.inner.lock().unwrap();
        if inner.stopped {
            return;
        }
        inner.last_tick = inner.last_tick.max(c.tick);
        let loading = matches!(c.pass, Pass::Load);
        // As with `live` below: a restored vehicle's census is not its chunk's own first load.
        let first = if restore.is_none() {
            inner.to_restore.remove(&place).is_some()
        } else {
            inner.to_restore.contains_key(&place)
        };
        // A place the log has no save or stack of brings back only what the records the crash
        // lost would have shown.
        let unknown = inner.recovery_bound.is_some()
            && !inner.carried_only
            && !inner.state.sealed_places.contains_key(&place)
            && !inner.state.homes.contains_key(&place);
        let restored = loading && (first || unknown);
        inner.restoring = restored;
        let (watched, vehicles) = if c.held.is_empty() || self.watched.is_empty() {
            (self.empty_counts.clone(), VehicleCounts::new())
        } else {
            let (counts, vehicles) = self.watched_counts(
                c.held,
                matches!(place, PlaceKey::Player(_) | PlaceKey::EntityChunk(..)),
            );
            (Some(Arc::new(counts)), vehicles)
        };
        if matches!(c.pass, Pass::Load)
            && let Some(counts) = &watched
            && let Some(old) = inner
                .state
                .sealed_places
                .get(&place)
                .filter(|old| old.sealed)
            && let Some(sealed) = &old.watched
        {
            let imported = restore
                .filter(|_| matches!(place, PlaceKey::EntityChunk(..)))
                .and_then(|(player, held)| {
                    let from = inner.state.sealed_places.get(&PlaceKey::Player(player))?;
                    Some((from, self.watched_counts(held, true).1))
                });
            let gains: Vec<_> = counts
                .iter()
                .filter_map(|(item, &actual)| {
                    let prior = *sealed.get(item)?;
                    let mut gain = actual.saturating_sub(prior);
                    if gain > 0
                        && let Some((from, imported)) = &imported
                    {
                        for (uuid, amounts) in imported {
                            let Some(&offered) = amounts.get(item) else {
                                continue;
                            };
                            let Some(&landed) =
                                vehicles.get(uuid).and_then(|counts| counts.get(item))
                            else {
                                continue;
                            };
                            let Some(&saved) =
                                from.vehicles.get(uuid).and_then(|counts| counts.get(item))
                            else {
                                continue;
                            };
                            let already_here = old
                                .vehicles
                                .get(uuid)
                                .and_then(|counts| counts.get(item))
                                .copied()
                                .unwrap_or_default();
                            gain = gain.saturating_sub(
                                offered.min(landed).min(saved).saturating_sub(already_here),
                            );
                        }
                    }
                    (gain > 0).then(|| (item.clone(), gain))
                })
                .collect();
            for (item, gain) in gains {
                inner.alert(
                    c.tick,
                    AlertKind::CountInflation,
                    0,
                    item,
                    None,
                    format!("{place:?} loaded {gain} more than its sealed total"),
                );
            }
        }
        let mut records = Vec::new();
        // A summoned entity or a restored vehicle brings a load census of a chunk that never
        // left: what reached that chunk since its last save is no stale copy.
        let stored = loading && !inner.live.contains(&place);
        match c.pass {
            Pass::Unload => {
                inner.live.remove(&place);
            }
            // A vehicle restored from its player's file can arrive before its chunk's own load.
            _ if restore.is_none() => {
                inner.live.insert(place.clone());
            }
            _ => {}
        }
        let view = inner.observe_view(c.tick, None, !loading, c.held, &mut records);
        let ids: HashSet<u64> = view.keys().copied().collect();
        if restored {
            let Inner {
                restored_unsaved,
                restored_ids,
                ..
            } = &mut *inner;
            let shown = restored_unsaved.entry(place.clone()).or_default();
            for &id in &ids {
                if shown.insert(id) {
                    *restored_ids.entry(id).or_default() += 1;
                }
            }
        }
        inner.reconcile(c.tick, &place, &view, !loading, &mut records);
        let context = Observation {
            tick: c.tick,
            actor: None,
            cause: None,
            mint: MintSource::Unattributed,
            before: &[],
            view: &view,
            loading,
            stored,
            restored,
            previous_high_water: inner.state.high_water_seq,
        };
        for &(stack, loc) in view.values() {
            inner.sight(&context, stack, loc, place.clone(), &mut records);
        }
        if matches!(c.pass, Pass::Save)
            && let Some(shown) = inner.restored_unsaved.remove(&place)
        {
            // The save confirms what the place holds now (see `Inner::recovery_ambiguous`): the
            // doubt its first load gave the IDs it showed ends, for each no other restored place
            // still unsaved showed.
            for id in shown {
                if let Some(count) = inner.restored_ids.get_mut(&id) {
                    *count -= 1;
                    if *count == 0 {
                        inner.restored_ids.remove(&id);
                    }
                }
            }
        }
        let current = inner.state.sealed_places.get(&place);
        let missing = inner.state.homes.get(&place).is_some_and(|home| {
            home.difference(&ids).any(|id| {
                let entry = &inner.state.active[id];
                !entry.missed() && !entry.mod_held()
            })
        });
        match c.pass {
            Pass::Save
                if missing
                    || current.map_or(!ids.is_empty() || watched.is_some(), |old| {
                        old.sealed
                            || old.ids != ids
                            || old.watched != watched
                            || old.vehicles != vehicles
                    }) =>
            {
                inner.record(
                    c.tick,
                    &mut records,
                    RecordKind::Seal {
                        place,
                        ids,
                        watched,
                        vehicles,
                    },
                );
            }
            Pass::Load | Pass::Unload => {
                let unloaded = matches!(c.pass, Pass::Unload);
                if missing || current.is_some_and(|old| old.sealed != unloaded) {
                    inner.record(
                        c.tick,
                        &mut records,
                        RecordKind::Load {
                            place,
                            ids,
                            unloaded,
                        },
                    );
                }
            }
            _ => {}
        }
        inner.append(Batch::census(c.tick), records);
        inner.restoring = false;
    }
}

/// Dropped without [`Flush::Shutdown`], the ledger makes its log durable but is not marked clean:
/// the process may be unwinding from a panic, or its world's save failed, so the next open treats
/// what it finds as after a crash.
impl Drop for Ledger {
    fn drop(&mut self) {
        if let Ok(inner) = self.inner.get_mut() {
            // A checkpoint the save queues carries the crash state with it, on the writer's
            // way out.
            inner.save(false);
        }
    }
}

#[cfg(test)]
#[path = "store_probe.rs"]
mod store_probe;
