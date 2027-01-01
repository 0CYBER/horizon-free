//! What every far ring of the server shares, every level's hub and every region's: the reader
//! threads, what the players want read, and the bodies read. No count of reads limits it:
//!
//! - Demand: each pass, a player's batch lists the columns its next batches need, closest first
//!   (`Far::window`). The readers take the players in turn and start a read as soon as one ends.
//!   A list is replaced by the player's next batch, so places left are not read.
//! - What the server can spare: all the readers while every tick is short and a CPU is idle,
//!   halved each second either stops being true, down to [`MIN_READERS`], and back one at a time
//!   after a calm spell (`lan::brake`).
//! - What the save doesn't have is known by region ([`Absent`]), so the columns of a world that ends inside the
//!   players' reach are not read one by one.
//! - Bytes: the bodies kept, read ahead or for players walking back, are at most [`BYTES`].

use super::{Empty, ReadBody, Reader, Source, Unsaved, View};
use crate::{
    fast_hash::{FxHashMap, FxHashSet},
    lan::brake::{Brake, Pace},
    lan::terrain_view::Faces,
    save::{RegionBits, region_bit},
};
use std::{
    collections::VecDeque,
    path::{Path, PathBuf},
    sync::{
        Arc, Condvar, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

/// Readers that stay at work however busy the server is: as many as one ring had.
pub const MIN_READERS: usize = 2;
const MAX_READERS: usize = 16;
/// The most bytes of bodies kept, the whole server together.
pub const BYTES: usize = 256 << 20;
/// ...and the most entries, chunks the save doesn't have among them.
const COUNT: usize = 1 << 17;
pub const KEPT_FOR: Duration = Duration::from_secs(300);
/// How long a chunk the save doesn't have (or not as a full chunk with its light) is not looked
/// for again.
pub const MISSING_FOR: Duration = Duration::from_secs(30);
/// A body not sent yet is kept over one sent already for this long.
const AWAITED_FOR: Duration = Duration::from_secs(2);
/// A player no batch was made for this long wants nothing any more.
const STALE: Duration = Duration::from_millis(500);
/// Chunks waiting for the save's writer past which nothing is read: gameplay's saves go first.
const WRITE_BACKLOG: usize = 512;
/// The fewest columns a player's list may hold, however many share the bytes.
const FEWEST: usize = 8;

/// A level of the store, and a chunk of it.
pub type Column = (u32, i32, i32);
/// Which body of a column: the ring it is for (0: any) and the terrain rules' generation.
pub type Variant = (u32, u64);
/// A ring and a connection.
pub type Player = (u32, u32);

/// A column a player's next batches need.
struct Want {
    column: Column,
    variant: Variant,
    source: Arc<Source>,
    view: Option<View>,
}

/// A column to read.
struct Job(Want);

#[derive(Default)]
struct Demand {
    wants: VecDeque<Want>,
    /// The columns listed this pass, the ones being read among them.
    listed: usize,
    served: Option<Instant>,
}

struct Entry {
    variant: Variant,
    /// None: the save has none to send.
    body: Option<(Arc<[u8]>, Option<Faces>)>,
    at: Instant,
    /// Taken by a batch.
    sent: bool,
    /// Its place in `awaited` or `sent`: an entry there with another number is left behind.
    place: u64,
}

impl Entry {
    fn bytes(&self) -> usize {
        self.body.as_ref().map_or(0, |(body, faces)| {
            body.len() + faces.as_ref().map_or(0, Faces::bytes)
        })
    }

    fn expired(&self) -> bool {
        let kept = if self.body.is_some() {
            KEPT_FOR
        } else {
            MISSING_FOR
        };
        self.at.elapsed() >= kept
    }
}

/// A region of a level of the store.
type Region = (u32, i32, i32);

fn region((level, x, z): Column) -> Region {
    (level, x >> 5, z >> 5)
}

/// The columns of a region the save has none to send of, for [`MISSING_FOR`] from `at`: those it doesn't hold,
/// and those read and found not to be finished. The second stay known for as long as nothing of the region is
/// written (`Unsaved::revision`).
struct Absent {
    at: Instant,
    revision: u64,
    columns: RegionBits,
}

/// An entry's place in the order they are dropped in.
type Place = (Column, Variant, u64, Instant);

#[derive(Default)]
struct State {
    /// The saves read, by their folder: a level's id is its place here.
    levels: Vec<PathBuf>,
    /// The rings with players being sent each level, `(level, ring)`: while there is one, what
    /// changes in it is told (`Pool::changed`), so what was read of it may be kept.
    watching: FxHashSet<(u32, u32)>,
    players: FxHashMap<Player, Demand>,
    /// The players in the order the readers come to them.
    turn: VecDeque<Player>,
    /// Columns being read, true once what is read is out of date.
    reading: FxHashMap<Column, Vec<(Variant, bool)>>,
    entries: FxHashMap<Column, Vec<Entry>>,
    absent: FxHashMap<Region, Absent>,
    awaited: VecDeque<Place>,
    sent: VecDeque<Place>,
    bytes: usize,
    count: usize,
    places: u64,
    stop: bool,
}

impl State {
    fn entry(&mut self, column: Column, variant: Variant) -> Option<&mut Entry> {
        self.entries
            .get_mut(&column)?
            .iter_mut()
            .find(|e| e.variant == variant)
    }

    fn remove(&mut self, column: Column, variant: Variant) -> Option<Entry> {
        let variants = self.entries.get_mut(&column)?;
        let at = variants.iter().position(|e| e.variant == variant)?;
        let entry = variants.swap_remove(at);
        if variants.is_empty() {
            self.entries.remove(&column);
        }
        self.bytes -= entry.bytes();
        self.count -= 1;
        Some(entry)
    }

    fn insert(&mut self, column: Column, variant: Variant, body: Option<ReadBody>) {
        self.remove(column, variant);
        self.places += 1;
        let entry = Entry {
            variant,
            body: body.map(|(body, faces)| (body.into(), faces)),
            at: Instant::now(),
            sent: false,
            place: self.places,
        };
        self.awaited
            .push_back((column, variant, entry.place, entry.at));
        self.bytes += entry.bytes();
        self.count += 1;
        self.entries.entry(column).or_default().push(entry);
    }

    /// What is known of a column's region, unless it has to be looked at again.
    fn region(&mut self, column: Column) -> Option<&mut Absent> {
        self.absent
            .get_mut(&region(column))
            .filter(|absent| absent.at.elapsed() < MISSING_FOR)
    }

    fn is_absent(&mut self, column: Column) -> bool {
        let (word, bit) = region_bit(column.1, column.2);
        self.region(column)
            .is_some_and(|absent| absent.columns[word] & bit != 0)
    }

    /// A column's region was looked at.
    fn looked(&mut self, column: Column, now: Unsaved) {
        let mut columns = now.unsaved;
        if let Some(old) = self.absent.get(&region(column))
            && old.revision == now.revision
        {
            for i in 0..columns.len() {
                columns[i] |= old.columns[i] & !now.queued[i];
            }
        }
        self.absent.insert(
            region(column),
            Absent {
                at: Instant::now(),
                revision: now.revision,
                columns,
            },
        );
    }

    fn live(&mut self, (column, variant, place, _): Place) -> bool {
        self.entry(column, variant)
            .is_some_and(|e| e.place == place)
    }

    /// Lets go of one entry: a body that has waited too long to be taken, else the one sent
    /// longest ago, else the one that has waited longest. False when there is none.
    fn drop_one(&mut self) -> bool {
        loop {
            let old = self
                .awaited
                .front()
                .is_some_and(|place| place.3.elapsed() >= AWAITED_FOR);
            let next = if old {
                self.awaited.pop_front()
            } else {
                self.sent.pop_front().or_else(|| self.awaited.pop_front())
            };
            let Some(place) = next else {
                return false;
            };
            if self.live(place) {
                self.remove(place.0, place.1);
                return true;
            }
        }
    }

    /// Down to `bytes` of bodies; the places left behind are swept once they are half.
    fn trim(&mut self, bytes: usize) {
        while (self.bytes > bytes || self.count > COUNT) && self.drop_one() {}
        if self.awaited.len() + self.sent.len() > 2 * self.count + 1024 {
            for queue in [false, true] {
                let mut places = std::mem::take(if queue {
                    &mut self.sent
                } else {
                    &mut self.awaited
                });
                places.retain(|&place| self.live(place));
                *(if queue {
                    &mut self.sent
                } else {
                    &mut self.awaited
                }) = places;
            }
        }
    }

    /// [`Pool::forget`].
    fn forget(&mut self, level: u32, ring: u32) {
        self.watching.remove(&(level, ring));
        if self.watching.iter().any(|of| of.0 == level) {
            return;
        }
        self.absent.retain(|region, _| region.0 != level);
        self.entries.retain(|column, variants| {
            if column.0 != level {
                return true;
            }
            self.count -= variants.len();
            self.bytes -= variants.iter().map(Entry::bytes).sum::<usize>();
            false
        });
        for (column, reads) in &mut self.reading {
            if column.0 == level {
                reads.iter_mut().for_each(|r| r.1 = true);
            }
        }
    }

    /// The next column to read, the players taking turns.
    fn next(&mut self) -> Option<Job> {
        for _ in 0..self.turn.len() {
            let player = self.turn.pop_front()?;
            let Some(demand) = self.players.get_mut(&player) else {
                continue;
            };
            if demand.served.is_none_or(|at| at.elapsed() >= STALE) {
                self.players.remove(&player);
                continue;
            }
            self.turn.push_back(player);
            while let Some(want) = self
                .players
                .get_mut(&player)
                .and_then(|d| d.wants.pop_front())
            {
                let Want {
                    column, variant, ..
                } = want;
                let read = self
                    .reading
                    .get(&column)
                    .is_some_and(|r| r.iter().any(|r| r.0 == variant));
                if read
                    || self.is_absent(column)
                    || self.entry(column, variant).is_some()
                    || want.source.save.pending_writes() > WRITE_BACKLOG
                {
                    continue;
                }
                self.reading
                    .entry(column)
                    .or_default()
                    .push((variant, false));
                return Some(Job(want));
            }
        }
        None
    }

    /// A column is no longer being read. Whether what was read of it is still up to date.
    fn finish(&mut self, column: Column, variant: Variant) -> bool {
        let Some(reads) = self.reading.get_mut(&column) else {
            return false;
        };
        let Some(at) = reads.iter().position(|r| r.0 == variant) else {
            return false;
        };
        let (_, stale) = reads.swap_remove(at);
        if reads.is_empty() {
            self.reading.remove(&column);
        }
        !stale
    }

    /// Keeps what was read of a column, `revision` being its region's when the read began.
    fn read(&mut self, want: &Want, revision: Option<u64>, body: Result<ReadBody, Empty>) {
        let (column, variant) = (want.column, want.variant);
        if !self.finish(column, variant)
            || matches!(body, Err(Empty::Unfinished)) && self.unfinished(column, revision)
        {
            return;
        }
        self.insert(column, variant, body.ok());
    }

    /// A column was read under this revision of its region and is not finished. Under another one it may have been
    /// finished since: it is then not noted here (false), but kept as an entry, which runs out.
    fn unfinished(&mut self, column: Column, revision: Option<u64>) -> bool {
        let Some(absent) = self
            .region(column)
            .filter(|absent| Some(absent.revision) == revision)
        else {
            return false;
        };
        let (word, bit) = region_bit(column.1, column.2);
        absent.columns[word] |= bit;
        true
    }
}

/// What a column's body is now.
pub enum Found {
    Body(Arc<[u8]>),
    Missing,
    /// Neither: to be wanted.
    Unread,
}

pub struct Pool {
    state: Mutex<State>,
    wake: Condvar,
    /// Readers that may not read now wait here.
    parked: Condvar,
    pub threads: usize,
    allowed: AtomicUsize,
    /// Whether the last second left time to spare ([`Pool::spare`]).
    spare: AtomicBool,
    /// What the rings keep themselves (protected bodies), counted against [`BYTES`].
    pub protected: AtomicUsize,
    /// A body's usual size, for the players' share of the bytes.
    body: AtomicUsize,
    players: AtomicUsize,
    /// Rings alive; the readers stop with the last.
    pub rings: AtomicUsize,
    ids: AtomicUsize,
    pace: Mutex<Speed>,
}

/// What moves the number of readers, once a second.
struct Speed {
    stepped: Instant,
    /// The worst average tick a ring reported since the last step.
    mspt: Option<f64>,
    brake: Brake,
    /// `/proc/stat`'s idle and total time at the last step.
    cpu: Option<(u64, u64)>,
}

impl Pool {
    pub fn start(Reader { read, unsaved }: Reader) -> Arc<Self> {
        let threads = (horizon_threads::available_parallelism().map_or(1, |n| n.get()) / 2)
            .clamp(MIN_READERS, MAX_READERS);
        let pool = Arc::new(Self {
            state: Default::default(),
            wake: Condvar::new(),
            parked: Condvar::new(),
            threads,
            allowed: AtomicUsize::new(threads),
            spare: AtomicBool::new(false),
            protected: AtomicUsize::new(0),
            body: AtomicUsize::new(64 << 10),
            players: AtomicUsize::new(0),
            rings: AtomicUsize::new(0),
            ids: AtomicUsize::new(1),
            pace: Mutex::new(Speed {
                stepped: Instant::now(),
                mspt: None,
                brake: Brake::default(),
                cpu: cpu_times().map(|(idle, total, _)| (idle, total)),
            }),
        });
        for n in 0..threads {
            let (pool, read, unsaved) = (pool.clone(), read.clone(), unsaved.clone());
            // Encoding a chunk asks the mods for their block entities' update tags
            // (`block_entity_update_tag`), which can enter a wasm mod: it needs the guest stack.
            let _ = horizon_guest_stack::spawn(format!("Far chunk reader #{n}"), move || {
                while let Some(Job(want)) = pool.take(n) {
                    let (_, x, z) = want.column;
                    let known = pool.lock().region(want.column).map(|a| a.revision);
                    let mut revision = known;
                    if known.is_none()
                        && let Some(now) = unsaved(&want.source, x, z)
                    {
                        revision = Some(now.revision);
                        let mut state = pool.lock();
                        state.looked(want.column, now);
                        if state.is_absent(want.column) {
                            state.finish(want.column, want.variant);
                            continue;
                        }
                    }
                    let body = read(&want.source, x, z, want.view.as_ref());
                    if let Ok((body, _)) = &body {
                        // A running mean, roughly: the share needs no better.
                        let mean = pool.body.load(Ordering::Relaxed);
                        pool.body
                            .store(mean - mean / 16 + body.len() / 16, Ordering::Relaxed);
                    }
                    let mut state = pool.lock();
                    state.read(&want, revision, body);
                    state.trim(BYTES.saturating_sub(pool.protected.load(Ordering::Relaxed)));
                }
            });
        }
        pool
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn take(&self, n: usize) -> Option<Job> {
        let mut state = self.lock();
        loop {
            if state.stop {
                return None;
            }
            let wait = if n >= self.allowed.load(Ordering::Relaxed) {
                &self.parked
            } else if let Some(job) = state.next() {
                return Some(job);
            } else {
                &self.wake
            };
            state = wait.wait(state).unwrap_or_else(PoisonError::into_inner);
        }
    }

    pub fn id(&self) -> u32 {
        self.ids.fetch_add(1, Ordering::Relaxed) as u32
    }

    /// The id of the level saved in `root`.
    pub fn level(&self, root: &Path) -> u32 {
        let levels = &mut self.lock().levels;
        let id = levels.iter().position(|l| l == root).unwrap_or_else(|| {
            levels.push(root.to_owned());
            levels.len() - 1
        });
        id as u32
    }

    /// The last ring is gone.
    pub fn stop(&self) {
        let mut state = self.lock();
        state.stop = true;
        state.players.clear();
        self.wake.notify_all();
        self.parked.notify_all();
    }

    /// A batch for `player` begins: what was listed for it is listed anew.
    pub fn serve(&self, player: Player) {
        let mut state = self.lock();
        if !state.players.contains_key(&player) {
            state.turn.push_back(player);
        }
        let demand = state.players.entry(player).or_default();
        demand.wants.clear();
        demand.listed = 0;
        demand.served = Some(Instant::now());
        self.players.store(state.players.len(), Ordering::Relaxed);
    }

    /// The most columns a player's list may hold now: half the bytes are for what is read ahead.
    pub fn share(&self) -> usize {
        let players = self.players.load(Ordering::Relaxed).max(1);
        let body = self.body.load(Ordering::Relaxed).max(1 << 10);
        (BYTES / 2 / players / body).max(FEWEST)
    }

    /// Lists a column for `player`, unless its list holds `window` columns already or the saves
    /// are behind. One being read counts, and is not listed again.
    pub fn want(
        &self,
        player: Player,
        window: usize,
        (column, variant): (Column, Variant),
        source: &Arc<Source>,
        view: impl FnOnce() -> Option<View>,
    ) {
        if source.save.pending_writes() > WRITE_BACKLOG {
            return;
        }
        let mut guard = self.lock();
        let state = &mut *guard;
        state.watching.insert((column.0, player.0));
        if !state.players.contains_key(&player) {
            state.turn.push_back(player);
        }
        let demand = state.players.entry(player).or_default();
        demand.served = Some(Instant::now());
        if demand.listed >= window {
            return;
        }
        demand.listed += 1;
        if state
            .reading
            .get(&column)
            .is_some_and(|r| r.iter().any(|r| r.0 == variant))
        {
            return;
        }
        drop(guard);
        // Outside the lock: a protected view takes copies of the column's neighbours.
        let view = view();
        if let Some(demand) = self.lock().players.get_mut(&player) {
            demand.wants.push_back(Want {
                column,
                variant,
                source: source.clone(),
                view,
            });
        }
        self.wake.notify_one();
    }

    /// [`Self::forget`], and the columns listed to be read from `source` are read no more. Under one lock: a
    /// reader that took one between the two would not know that what it reads is out of date.
    pub fn release(&self, level: u32, ring: u32, source: &Arc<Source>) {
        let mut state = self.lock();
        for demand in state.players.values_mut() {
            demand
                .wants
                .retain(|want| !Arc::ptr_eq(&want.source, source));
        }
        state.forget(level, ring);
    }

    /// The body kept for any ring, for `ring` to send; marked as taken unless it only looks
    /// ahead.
    pub fn find(&self, column: Column, ring: u32, take: bool) -> Found {
        let mut state = self.lock();
        let state = &mut *state;
        state.watching.insert((column.0, ring));
        if state.is_absent(column) {
            return Found::Missing;
        }
        let variant = (0, 0);
        let places = state.places;
        let Some(entry) = state.entry(column, variant) else {
            return Found::Unread;
        };
        if entry.expired() {
            state.remove(column, variant);
            return Found::Unread;
        }
        let Some((body, _)) = &entry.body else {
            return Found::Missing;
        };
        let body = body.clone();
        if take && !entry.sent {
            entry.sent = true;
            entry.place = places + 1;
            state.places += 1;
            state
                .sent
                .push_back((column, variant, places + 1, Instant::now()));
        }
        Found::Body(body)
    }

    /// The body read for one ring, which keeps it from here on. None: not read.
    pub fn claim(&self, column: Column, variant: Variant) -> Option<Option<(Arc<[u8]>, Faces)>> {
        let mut state = self.lock();
        if state.is_absent(column) {
            return Some(None);
        }
        let entry = state.entry(column, variant)?;
        if entry.expired() {
            state.remove(column, variant);
            return None;
        }
        if entry.body.is_none() {
            return Some(None);
        }
        let (body, faces) = state.remove(column, variant)?.body?;
        Some(faces.map(|faces| (body, faces)))
    }

    /// A column changed: what was read of it, or is being read, is out of date.
    pub fn changed(&self, column: Column) {
        let mut state = self.lock();
        if let Some(absent) = state.absent.get_mut(&region(column)) {
            let (word, bit) = region_bit(column.1, column.2);
            absent.columns[word] &= !bit;
        }
        while let Some(variant) = state
            .entries
            .get(&column)
            .and_then(|v| v.first())
            .map(|e| e.variant)
        {
            state.remove(column, variant);
        }
        if let Some(reads) = state.reading.get_mut(&column) {
            reads.iter_mut().for_each(|r| r.1 = true);
        }
    }

    /// Nothing read of a level is kept once `ring` has no players in it, unless another ring's
    /// are being sent it.
    pub fn forget(&self, level: u32, ring: u32) {
        self.lock().forget(level, ring);
    }

    /// A ring is gone.
    pub fn leave(&self, ring: u32) {
        self.lock().watching.retain(|of| of.1 != ring);
    }

    /// A ring's average tick.
    pub fn report(&self, mspt: f64) {
        let mut pace = self.pace.lock().unwrap_or_else(PoisonError::into_inner);
        pace.mspt = Some(pace.mspt.map_or(mspt, |worst| worst.max(mspt)));
    }

    /// Once a second (called every pass): players gone are forgotten, and the number of readers
    /// that may read from now on.
    pub fn step(&self) {
        let Ok(mut pace) = self.pace.try_lock() else {
            return;
        };
        if pace.stepped.elapsed() < Duration::from_secs(1) {
            return;
        }
        pace.stepped = Instant::now();
        let now = cpu_times();
        let idle = match (pace.cpu, now) {
            (Some((idle0, total0)), Some((idle, total, cpus))) if total > total0 => {
                Some(idle.saturating_sub(idle0) as f64 / (total - total0) as f64 * cpus as f64)
            }
            _ => None,
        };
        pace.cpu = now.map(|(idle, total, _)| (idle, total));
        let mspt = pace.mspt.take();
        let allowed = self.allowed.load(Ordering::Relaxed);
        let next = readers(&mut pace.brake, mspt, idle, allowed, self.threads);
        drop(pace);
        let mut state = self.lock();
        state
            .players
            .retain(|_, d| d.served.is_some_and(|at| at.elapsed() < STALE));
        // Nobody asked for these regions again since they ran out.
        state
            .absent
            .retain(|_, absent| absent.at.elapsed() < 2 * MISSING_FOR);
        self.players.store(state.players.len(), Ordering::Relaxed);
        log::debug!(
            "far ring: {next} of {} readers (tick {mspt:?} ms, idle CPUs {idle:?}), {} players, \
             {} MiB kept",
            self.threads,
            state.players.len(),
            state.bytes >> 20,
        );
        // Under the lock: no reader is between its look at `allowed` and its wait.
        self.allowed.store(next, Ordering::Relaxed);
        self.spare
            .store(has_spare(allowed, next), Ordering::Relaxed);
        self.wake.notify_all();
        self.parked.notify_all();
    }

    /// Whether the last second left the server time to spare. Not before the first is over.
    pub fn spare(&self) -> bool {
        self.spare.load(Ordering::Relaxed)
    }

    #[cfg(test)]
    pub fn set_spare(&self, spare: bool) {
        self.spare.store(spare, Ordering::Relaxed);
    }

    #[cfg(test)]
    pub fn idle(&self) -> bool {
        let state = self.lock();
        state.reading.is_empty() && state.players.values().all(|d| d.wants.is_empty())
    }

    /// Every entry as if kept that much longer.
    #[cfg(test)]
    pub fn age(&self, by: Duration) {
        let mut state = self.lock();
        for entry in state.entries.values_mut().flatten() {
            entry.at -= by;
        }
        for absent in state.absent.values_mut() {
            absent.at -= by;
        }
    }

    #[cfg(test)]
    pub fn kept(&self) -> (usize, usize) {
        let state = self.lock();
        (state.count, state.bytes)
    }
}

/// The readers allowed after one second with the average tick `mspt` (none reported: it says
/// nothing) and `idle` CPUs' worth of idle time (unknown off Linux).
fn readers(
    brake: &mut Brake,
    mspt: Option<f64>,
    idle: Option<f64>,
    allowed: usize,
    threads: usize,
) -> usize {
    let pace = if idle.is_some_and(|idle| idle < 1.0) {
        // No time to spare: the calm spell starts again.
        *brake = Brake::default();
        Pace::In
    } else {
        mspt.map_or(Pace::Hold, |mspt| brake.step(mspt))
    };
    match pace {
        Pace::In => (allowed / 2).max(MIN_READERS),
        Pace::Out if idle.is_none_or(|idle| idle >= 2.0) => allowed + 1,
        Pace::Out | Pace::Hold => allowed,
    }
    .min(threads)
}

/// Whether a second that took the readers from `allowed` to `next` left time to spare: it took none
/// away, and they are not at the fewest.
fn has_spare(allowed: usize, next: usize) -> bool {
    next >= allowed && next > MIN_READERS
}

/// The machine's idle and total CPU time so far, and its CPUs.
fn cpu_times() -> Option<(u64, u64, usize)> {
    if !cfg!(any(target_os = "linux", target_os = "android")) {
        return None;
    }
    parse_cpu_times(&std::fs::read_to_string("/proc/stat").ok()?)
}

fn parse_cpu_times(stat: &str) -> Option<(u64, u64, usize)> {
    let mut lines = stat.lines();
    // user nice system idle iowait irq softirq steal (guest time is in user's already).
    let times: Vec<u64> = lines
        .next()?
        .strip_prefix("cpu ")?
        .split_ascii_whitespace()
        .take(8)
        .map_while(|v| v.parse().ok())
        .collect();
    let idle = times.get(3)? + times.get(4)?;
    let cpus = lines.take_while(|line| line.starts_with("cpu")).count();
    Some((idle, times.iter().sum(), cpus))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lan::brake::CALM_SECONDS;

    #[test]
    fn players_alternate_in_list_order() {
        use super::super::tests::{ask, far};

        let mut far = far(Default::default());
        // Park the readers so this test sees each selection under the pool lock.
        far.pool.allowed.store(0, Ordering::Relaxed);
        for player in [1, 2] {
            far.serve(player);
            ask(&mut far, player as i32 * 10, 3);
        }
        let mut state = far.pool.lock();
        for x in [10, 20, 11, 21, 12, 22] {
            let Job(want) = state.next().unwrap();
            assert_eq!(want.column.1, x);
        }
        assert!(state.next().is_none());
    }

    #[test]
    fn a_second_that_takes_readers_away_leaves_nothing_to_spare() {
        assert!(has_spare(8, 8));
        assert!(!has_spare(8, 4));
        assert!(has_spare(4, 4));
        assert!(!has_spare(2, 2));
        assert!(has_spare(2, 3));
    }

    #[test]
    fn readers_give_way_to_long_ticks_and_a_busy_cpu_and_come_back_slowly() {
        let mut brake = Brake::default();
        let mut step = |mspt, idle, allowed| readers(&mut brake, mspt, idle, allowed, 8);
        // Long ticks, then no idle CPU although the ticks are short.
        assert_eq!(step(Some(60.0), Some(8.0), 8), 4);
        assert_eq!(step(Some(5.0), Some(0.2), 8), 4);
        assert_eq!(step(Some(5.0), Some(0.2), 2), 2);
        for _ in 0..CALM_SECONDS - 1 {
            assert_eq!(step(Some(5.0), Some(8.0), 2), 2);
        }
        assert_eq!(step(Some(5.0), Some(8.0), 2), 3);
    }

    #[test]
    fn idle_time_is_read_from_proc_stat() {
        let stat = "cpu  10 0 20 60 5 1 4 0 7 0\ncpu0 5 0 10 30 2 0 2 0 3 0\n\
                    cpu1 5 0 10 30 3 1 2 0 4 0\nintr 9\n";
        assert_eq!(parse_cpu_times(stat), Some((65, 100, 2)));
    }

    /// The bytes are the only hard limit: past them a body sent goes before one still awaited.
    #[test]
    fn past_the_bytes_a_body_sent_goes_first() {
        let mut state = State::default();
        for x in 0..4 {
            state.insert((1, x, 0), (0, 0), Some((vec![0; 1000], None)));
        }
        // Column 2 has been taken.
        let entry = state.entry((1, 2, 0), (0, 0)).unwrap();
        (entry.sent, entry.place) = (true, 99);
        state
            .sent
            .push_back(((1, 2, 0), (0, 0), 99, Instant::now()));
        state.trim(3000);
        assert!(state.entry((1, 2, 0), (0, 0)).is_none());
        assert!(state.entry((1, 0, 0), (0, 0)).is_some());
        state.trim(2000);
        assert!(state.entry((1, 0, 0), (0, 0)).is_none());
        assert_eq!((state.count, state.bytes), (2, 2000));
    }
}
