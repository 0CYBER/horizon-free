//! A vanilla dimension's terrain on a GPU, a tile of chunks at a time: density, aquifers, ore veins, carvers,
//! biomes, surface rules, heightmaps and fluid updates, block for block what the CPU makes.
//! The CPU still finds the structures before and decorates after, and makes
//! every chunk the GPU can't: while the shaders are being compiled, where a tile left a chunk to it, after
//! an error, and in any level whose terrain has something the shaders don't know.
mod density;
mod program;
mod rules;
mod world;

use crossbeam_channel::{Receiver, RecvTimeoutError, Sender};
use horizon_core::position::ChunkPos;
use horizon_gpu_compute::{Frame, Gpu, Kit, Step, is_sampled, sampled_of};
use horizon_world::{
    registry::BlockStateId,
    worldgen::generator::{
        GeneratorWorker, OverworldGenerator, ProtoChunk,
        gpu::{Level, Prepared, Tile},
    },
};
use program::{PIECES, SIZE, SMALL, Terrain};
use std::{
    collections::{HashMap, HashSet},
    path::PathBuf,
    sync::{
        Arc, Condvar, Mutex, MutexGuard, OnceLock, PoisonError,
        atomic::{
            AtomicBool, AtomicU64, AtomicUsize,
            Ordering::{AcqRel, Relaxed},
        },
    },
    thread::JoinHandle,
    time::{Duration, Instant},
};
use world::World;

pub type Error = Box<dyn std::error::Error + Send + Sync>;

const CHUNKS: usize = (SIZE[0] * SIZE[1]) as usize;
/// Chunks from the middle of the world to its edge, 30,000,000 blocks out.
const EDGE: i32 = 1_875_000;
/// Tiles kept until all of their chunks are taken; the oldest finished one goes first.
const KEPT_TILES: usize = 64;
/// Without work for this long, the GPU's memory is given back.
const IDLE: Duration = Duration::from_secs(10);
/// Chunks that have to be the CPU's before the GPU's are used without a look.
const PROOF: u64 = 2 * CHUNKS as u64;

pub type Ready = Box<dyn FnOnce() + Send>;

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Chunks of a tile that a worker prepares in one go: side by side, they ask for mostly the same
/// structure starts.
const RUN: usize = 4;

/// One tile: its chunks' structures first, found by the workers that want chunks of it or of a later
/// one, then what the GPU made.
struct Job {
    corner: ChunkPos,
    size: [i32; 2],
    /// The next run of chunks to prepare, and how many are not done.
    next_run: AtomicUsize,
    runs_left: AtomicUsize,
    prepared: Vec<Mutex<Option<Prepared>>>,
    /// The chunks that don't wait to be taken any more: taken, or read from disk.
    left: Vec<AtomicBool>,
    untaken: AtomicUsize,
    /// Who waits for the tile; None once it is there.
    waiting: Mutex<Option<Vec<Ready>>>,
    tile: OnceLock<Option<Tile>>,
    order: u64,
}
impl Job {
    fn chunks(&self) -> usize {
        (self.size[0] * self.size[1]) as usize
    }
    /// The chunk's place in the tile, if it is one of its.
    fn index(&self, pos: ChunkPos) -> Option<usize> {
        let (x, z) = (pos.x - self.corner.x, pos.z - self.corner.z);
        let inside = (0..self.size[0]).contains(&x) && (0..self.size[1]).contains(&z);
        inside.then(|| (x * self.size[1] + z) as usize)
    }
    fn position(&self, index: usize) -> ChunkPos {
        let (x, z) = (index / self.size[1] as usize, index % self.size[1] as usize);
        ChunkPos::new(self.corner.x + x as i32, self.corner.z + z as i32)
    }
    /// Counts the chunk as no longer waiting to be taken: how many did before, unless it already didn't.
    fn leave(&self, index: usize) -> Option<usize> {
        let first = !self.left[index].swap(true, Relaxed);
        first.then(|| self.untaken.fetch_sub(1, Relaxed))
    }
    /// Whether `pos` is in the tile or at most a [`SIZE`] tile beside it.
    fn near(&self, pos: ChunkPos) -> bool {
        let gap = |at: i32, from: i32, size: i32| (from - at).max(at - (from + size - 1)).max(0);
        gap(pos.x, self.corner.x, self.size[0]) <= SIZE[0]
            && gap(pos.z, self.corner.z, self.size[1]) <= SIZE[1]
    }
    fn finish(&self, tile: Option<Tile>) {
        let _ = self.tile.set(tile);
        let waiting = lock(&self.waiting).take();
        for ready in waiting.into_iter().flatten() {
            ready();
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum State {
    /// No chunk has been asked for: a level no one has gone to costs no video memory, nor time.
    Asleep,
    Opening,
    Open,
    Broken,
}
/// Counts for the log and the bench.
#[derive(Default)]
pub struct Counts {
    pub gpu_chunks: AtomicU64,
    pub cpu_chunks: AtomicU64,
    /// Chunks that were compared, and those that were not the CPU's.
    pub compared_chunks: AtomicU64,
    pub wrong_chunks: AtomicU64,
    pub tiles: AtomicU64,
    /// Microseconds from submitting tiles to having their bytes.
    pub gpu_micros: AtomicU64,
}
/// What the thread that owns the GPU's program shares.
struct Shared {
    state: Mutex<State>,
    changed: Condvar,
    counts: Counts,
    proof: OnceLock<horizon_gpu_compute::ProgramProof>,
    /// Whether every chunk is made on the CPU too, and compared.
    comparing: AtomicBool,
    /// The level closes, so tiles still waiting for the GPU are not made.
    closing: AtomicBool,
}
impl Shared {
    fn set(&self, state: State) {
        *lock(&self.state) = state;
        self.changed.notify_all();
    }
    fn state(&self) -> State {
        *lock(&self.state)
    }
    /// Starts the thread's work, if it has not started.
    fn wake(&self) {
        let mut state = lock(&self.state);
        if *state == State::Asleep {
            *state = State::Opening;
            self.changed.notify_all();
        }
    }
    /// Waits for [`Self::wake`]; false if the level closed first.
    fn woken(&self) -> bool {
        let mut state = lock(&self.state);
        while *state == State::Asleep {
            let changed = self.changed.wait(state);
            state = changed.unwrap_or_else(PoisonError::into_inner);
        }
        *state == State::Opening
    }
}

/// The shaders that make the terrain of `generator`'s level, by name, to look at them.
pub fn shaders(generator: &OverworldGenerator) -> Result<Vec<(&'static str, Vec<u32>)>, Error> {
    Ok(program::terrain(&generator.gpu_parts()?)?.program.shaders)
}

/// What is to be asked for before a worker wants it.
#[derive(Default)]
struct Ahead {
    /// The chunk the view is around, and how many chunks it reaches.
    view: Option<(ChunkPos, i32)>,
    /// The view moved, and no chunk has been asked for since.
    moved: bool,
    /// The corners of the view's tiles that are to be asked for, the nearest last.
    next: Vec<ChunkPos>,
    /// The corners of the view's tiles that have been asked for, so that one whose chunks are all taken
    /// is not made again.
    asked: HashSet<(i32, i32)>,
    closed: bool,
}

/// The tiles that are wanted, and the way to the thread that makes them.
#[derive(Default)]
struct Tiles {
    jobs: Mutex<HashMap<Key, Arc<Job>>>,
    /// None once the level closes, which ends the thread.
    /// A tile to make, or None to take the GPU's memory before the first tile is ready for it.
    send: Mutex<Option<Sender<Option<Arc<Job>>>>>,
    order: AtomicU64,
    ahead: Mutex<Ahead>,
    /// The view's chunks that were read from disk, which no one takes from a tile. Locked after `jobs`.
    disk: Mutex<HashSet<(i32, i32)>>,
    more: Condvar,
}
impl Tiles {
    fn send(&self, job: Option<Arc<Job>>) -> bool {
        let send = lock(&self.send);
        send.as_ref().is_some_and(|send| send.send(job).is_ok())
    }
    /// The tile to make `pos` with: a [`SMALL`] one around it where no tile is near, else its [`SIZE`] one.
    fn job(&self, pos: ChunkPos) -> Arc<Job> {
        let mut jobs = lock(&self.jobs);
        // It is to be made, whatever was read before.
        lock(&self.disk).remove(&(pos.x, pos.z));
        if let Some(job) = find(&jobs, pos) {
            return job;
        }
        let small = !jobs.values().any(|job| job.near(pos));
        let (corner, size) = if small {
            let corner = ChunkPos::new(pos.x - SMALL[0] / 2, pos.z - SMALL[1] / 2);
            (corner, SMALL)
        } else {
            (big(pos), SIZE)
        };
        let job = self.insert(&mut jobs, corner, size);
        drop(jobs);
        self.send(None);
        job
    }
    fn insert(
        &self,
        jobs: &mut HashMap<Key, Arc<Job>>,
        corner: ChunkPos,
        size: [i32; 2],
    ) -> Arc<Job> {
        if jobs.len() >= KEPT_TILES {
            let oldest = (jobs.iter())
                .filter(|(_, job)| job.tile.get().is_some())
                .min_by_key(|(_, job)| job.order)
                .map(|(key, _)| *key);
            if let Some(oldest) = oldest {
                jobs.remove(&oldest);
            }
        }
        let chunks = (size[0] * size[1]) as usize;
        let job = Arc::new(Job {
            corner,
            size,
            next_run: AtomicUsize::new(0),
            runs_left: AtomicUsize::new(chunks / RUN),
            prepared: (0..chunks).map(|_| Mutex::default()).collect(),
            left: (0..chunks).map(|_| AtomicBool::new(false)).collect(),
            untaken: AtomicUsize::new(chunks),
            waiting: Mutex::new(Some(Vec::new())),
            tile: OnceLock::new(),
            order: self.order.fetch_add(1, Relaxed),
        });
        let disk = lock(&self.disk);
        for index in 0..chunks {
            let at = job.position(index);
            if disk.contains(&(at.x, at.z)) {
                job.leave(index);
            }
        }
        jobs.insert(key(&job), job.clone());
        job
    }
    /// The chunk was read from disk. Its tile no longer waits for it to be taken, which would keep it
    /// among those [`Self::refill`] has no room beside.
    fn loaded(&self, pos: ChunkPos) {
        let view = lock(&self.ahead).view;
        if !view.is_some_and(|(center, radius)| sees(center, radius, pos, [1, 1])) {
            return;
        }
        let jobs = lock(&self.jobs);
        lock(&self.disk).insert((pos.x, pos.z));
        for job in jobs.values() {
            if let Some(index) = job.index(pos) {
                job.leave(index);
            }
        }
    }
    /// Forgets a tile whose chunks are all taken, and notes it as asked for. Unless a newer one of its
    /// place has replaced it, which chunks may be waiting for.
    fn done(&self, job: &Arc<Job>) {
        let mut jobs = lock(&self.jobs);
        if !(jobs.get(&key(job))).is_some_and(|kept| Arc::ptr_eq(kept, job)) {
            return;
        }
        jobs.remove(&key(job));
        drop(jobs);
        if job.size == SIZE {
            (lock(&self.ahead).asked).insert((job.corner.x, job.corner.z));
        }
    }
    /// The oldest tile up to `order` with chunks no one has started to prepare.
    fn unprepared(&self, order: u64) -> Option<Arc<Job>> {
        (lock(&self.jobs).values())
            .filter(|job| job.order <= order && job.next_run.load(Relaxed) < job.chunks() / RUN)
            .min_by_key(|job| job.order)
            .cloned()
    }
    /// Prepares one run of the tile's chunks, if one is left, and sends the tile after its last.
    fn prepare(&self, worker: &mut GeneratorWorker, job: &Arc<Job>) {
        let run = job.next_run.fetch_add(1, Relaxed);
        if run >= job.chunks() / RUN {
            return;
        }
        for index in run * RUN..(run + 1) * RUN {
            *lock(&job.prepared[index]) = worker.gpu_prepare(job.position(index));
        }
        let last = job.runs_left.fetch_sub(1, AcqRel) == 1;
        if last && job.tile.get().is_none() && !self.send(Some(job.clone())) {
            job.finish(None);
        }
    }
    /// Takes the view to be around `center`, and forgets the tiles that were left behind.
    fn set_view(&self, center: ChunkPos, radius: i32) {
        let mut ahead = lock(&self.ahead);
        if ahead.view == Some((center, radius)) {
            return;
        }
        ahead.view = Some((center, radius));
        ahead.moved = true;
        ahead.next.clear();
        lock(&self.disk).retain(|&(x, z)| sees(center, radius, ChunkPos::new(x, z), [1, 1]));
        ahead
            .asked
            .retain(|&(x, z)| sees(center, radius, ChunkPos::new(x, z), SIZE));
        lock(&self.jobs).retain(|_, job| {
            if sees(center, radius, job.corner, job.size) {
                return true;
            }
            // A tile a chunk waits for stays; one no one waits for is called off.
            let mut waiting = lock(&job.waiting);
            match &*waiting {
                Some(chunks) if !chunks.is_empty() => true,
                _ => {
                    *waiting = None;
                    let _ = job.tile.set(None);
                    false
                }
            }
        });
    }
    /// Once a chunk is asked for in a new view, so are all of the view's tiles, nearest first. A view
    /// whose chunks are all saved asks for none.
    fn ask_for_view(&self) {
        let mut ahead = lock(&self.ahead);
        if !std::mem::take(&mut ahead.moved) {
            return;
        }
        let Some((center, radius)) = ahead.view else {
            return;
        };
        ahead.next = tiles_of(center, radius);
        let Ahead { next, asked, .. } = &mut *ahead;
        next.retain(|corner| !asked.contains(&(corner.x, corner.z)));
        self.refill(&mut ahead);
        drop(ahead);
        self.send(None);
        self.more.notify_all();
    }
    /// Makes jobs of the next tiles while there is room for them: not more than half of the kept tiles
    /// wait for their first chunk to be taken.
    fn refill(&self, ahead: &mut Ahead) {
        let mut jobs = lock(&self.jobs);
        let mut untouched = (jobs.values())
            .filter(|job| job.untaken.load(Relaxed) == job.chunks())
            .count();
        while untouched < KEPT_TILES / 2
            && let Some(corner) = ahead.next.pop()
        {
            // Nothing to make of a tile that is all on disk.
            let disk = lock(&self.disk);
            let mut of_tile = (0..SIZE[0]).flat_map(|x| (0..SIZE[1]).map(move |z| (x, z)));
            if of_tile.all(|(x, z)| disk.contains(&(corner.x + x, corner.z + z))) {
                continue;
            }
            drop(disk);
            ahead.asked.insert((corner.x, corner.z));
            if !jobs.contains_key(&(corner.x, corner.z, false)) {
                let job = self.insert(&mut jobs, corner, SIZE);
                untouched += usize::from(job.untaken.load(Relaxed) == job.chunks());
            }
        }
    }
    /// The thread that prepares tiles ahead of the workers, oldest first.
    fn prepare_ahead(&self, mut worker: GeneratorWorker) {
        let mut ahead = lock(&self.ahead);
        while !ahead.closed {
            self.refill(&mut ahead);
            if let Some(job) = self.unprepared(u64::MAX) {
                drop(ahead);
                self.prepare(&mut worker, &job);
                ahead = lock(&self.ahead);
            } else if ahead.next.is_empty() {
                worker.release();
                let woken = self.more.wait(ahead);
                ahead = woken.unwrap_or_else(PoisonError::into_inner);
            } else {
                // For room: chunks are being taken.
                let woken = self.more.wait_timeout(ahead, Duration::from_millis(100));
                ahead = woken.unwrap_or_else(PoisonError::into_inner).0;
            }
        }
    }
}

/// The terrain of one level.
pub struct GpuTerrain {
    shared: Arc<Shared>,
    tiles: Arc<Tiles>,
    thread: Option<JoinHandle<()>>,
    /// Prepares tiles before the workers ask for their chunks.
    preparing: Option<JoinHandle<()>>,
}
impl GpuTerrain {
    /// Compiles the shaders for `generator`'s level on a thread of its own when the first chunk is asked for,
    /// or says why only the CPU can make its terrain. `folder` is where the compiled shaders are kept. With `compare`, every
    /// chunk is made on the CPU too, even once the GPU has proven itself.
    pub fn open(
        generator: &OverworldGenerator,
        folder: PathBuf,
        compare: bool,
    ) -> Result<Self, Error> {
        let terrain = program::terrain(&generator.gpu_parts()?)?;
        let (send, receive) = crossbeam_channel::unbounded::<Option<Arc<Job>>>();
        let shared = Arc::new(Shared {
            state: Mutex::new(State::Asleep),
            changed: Condvar::new(),
            counts: Counts::default(),
            proof: OnceLock::new(),
            comparing: AtomicBool::new(true),
            closing: AtomicBool::new(false),
        });
        let its = shared.clone();
        let thread = std::thread::Builder::new()
            .name("gpu terrain".into())
            .spawn(move || {
                if !its.woken() {
                    return;
                }
                if let Err(why) = work(terrain, &folder, compare, &its, &receive) {
                    log::warn!("Horizon: no terrain on the GPU: {why}");
                }
                its.set(State::Broken);
                for job in receive.into_iter().flatten() {
                    job.finish(None);
                }
            })?;
        let tiles = Arc::new(Tiles {
            send: Mutex::new(Some(send)),
            ..Tiles::default()
        });
        let (theirs, worker) = (tiles.clone(), generator.worker());
        let preparing = std::thread::Builder::new()
            .name("gpu prepare".into())
            .spawn(move || theirs.prepare_ahead(worker));
        let preparing = match preparing {
            Ok(handle) => handle,
            Err(why) => {
                shared.set(State::Broken);
                let _ = thread.join();
                return Err(why.into());
            }
        };
        Ok(Self {
            shared,
            tiles,
            thread: Some(thread),
            preparing: Some(preparing),
        })
    }
    pub fn counts(&self) -> &Counts {
        &self.shared.counts
    }
    /// Waits until the GPU is open; false if it can't be used.
    pub fn wait(&self) -> bool {
        self.shared.wake();
        let mut state = lock(&self.shared.state);
        while *state == State::Opening {
            let changed = self.shared.changed.wait(state);
            state = changed.unwrap_or_else(PoisonError::into_inner);
        }
        *state == State::Open
    }
    /// Chunks worth asking for at once, so the next tiles are on their way while one is unpacked.
    pub fn deferred_jobs(&self) -> usize {
        if self.shared.state() == State::Open {
            4 * CHUNKS
        } else {
            0
        }
    }
    /// Where the streamed view is: the next chunk asked for in it asks for all of its tiles.
    pub fn set_view(&self, center: ChunkPos, radius: i32) {
        self.tiles.set_view(center, radius);
    }
    /// A chunk of the view was read from disk, so nothing will ask its tile for it.
    pub fn loaded(&self, pos: ChunkPos) {
        self.tiles.loaded(pos);
    }
    /// Forgets the finished tiles: chunks no one has asked for yet, past the edge of the view.
    pub fn forget(&self) {
        lock(&self.tiles.jobs).retain(|_, job| job.tile.get().is_none());
    }
    /// Whether the chunk's tile is on its way: then `ready` is called when it is there, and
    /// [`Self::proto`] has the chunk. Helps to find the tile's structures first. Dropping this can drop a
    /// `ready` that was not called yet: the level has closed, and its chunks with it.
    pub fn defer(
        &self,
        worker: &mut GeneratorWorker,
        pos: ChunkPos,
        ready: impl FnOnce() -> Ready,
    ) -> bool {
        // Past the world's edge blocks' places don't fit the shaders' numbers.
        let inside = pos.x.abs().max(pos.z.abs()) <= EDGE;
        if !inside {
            return false;
        }
        if self.shared.state() != State::Open {
            self.shared.wake();
            return false;
        }
        let job = self.tiles.job(pos);
        self.tiles.ask_for_view();
        // The oldest tile first, which is the nearest one: a few tiles prepared side by side would
        // all reach the GPU late.
        while let Some(first) = self.tiles.unprepared(job.order) {
            self.tiles.prepare(worker, &first);
        }
        match &mut *lock(&job.waiting) {
            Some(waiting) => {
                waiting.push(ready());
                true
            }
            None => false,
        }
    }
    /// The chunk from its tile, or None for the CPU to make it.
    pub fn proto(&self, worker: &mut GeneratorWorker, pos: ChunkPos) -> Option<ProtoChunk> {
        let counts = self.counts();
        let made = self.take(worker, pos);
        let count = if made.is_some() {
            &counts.gpu_chunks
        } else {
            &counts.cpu_chunks
        };
        count.fetch_add(1, Relaxed);
        made
    }
    fn take(&self, worker: &mut GeneratorWorker, pos: ChunkPos) -> Option<ProtoChunk> {
        let job = find(&lock(&self.tiles.jobs), pos)?;
        let index = job.index(pos)?;
        let tile = job.tile.get()?;
        let prepared = lock(&job.prepared[index]).take();
        let untaken = job.leave(index);
        if untaken == Some(job.chunks()) {
            // Room for another tile. The lock, so that who prepares them doesn't miss it.
            drop(lock(&self.tiles.ahead));
            self.tiles.more.notify_all();
        }
        if untaken == Some(1) {
            self.tiles.done(&job);
        }
        // None where only the CPU can make the chunk, which counts as taken all the same.
        let prepared = prepared?;
        let tile = tile.as_ref()?;
        tile.index(pos)?;
        let broken = |why: &dyn std::fmt::Display| {
            log::error!("Horizon: chunk {} {} from the GPU: {why}", pos.x, pos.z);
            if self.counts().wrong_chunks.fetch_add(1, Relaxed) == 0
                && let Some(proof) = self.shared.proof.get()
            {
                proof.refuse();
            }
            self.shared.set(State::Broken);
        };
        if self.shared.state() == State::Broken {
            return None;
        }
        // A chunk of every tile and of every square always is, as a proven shader can still meet something new.
        let compared = is_sampled(pos.x, pos.z)
            || index == sampled_of(job.corner.x, job.corner.z, job.chunks())
            || self.shared.comparing.load(Relaxed);
        let cpu = compared.then(|| worker.generate_proto(pos));
        let made = match worker.gpu_proto(tile, pos, prepared) {
            Ok(made) => made,
            Err(why) => {
                broken(&why);
                return None;
            }
        };
        match cpu {
            None => Some(made),
            Some(Err(_)) => None,
            Some(Ok(cpu)) => {
                if let Some(what) = cpu.first_difference(&made) {
                    broken(&format!("a wrong {what}"));
                } else {
                    self.counts().compared_chunks.fetch_add(1, Relaxed);
                }
                Some(cpu)
            }
        }
    }
}
impl Drop for GpuTerrain {
    /// Waits for the thread, as the driver crashes when the process ends while the GPU still works; but not
    /// for shaders that are being compiled, which can take seconds.
    fn drop(&mut self) {
        self.shared.closing.store(true, Relaxed);
        lock(&self.tiles.ahead).closed = true;
        self.tiles.more.notify_all();
        if let Some(thread) = self.preparing.take() {
            let _ = thread.join();
        }
        *lock(&self.tiles.send) = None;
        {
            let mut state = lock(&self.shared.state);
            if *state == State::Asleep {
                *state = State::Broken;
                self.shared.changed.notify_all();
            }
        }
        let compiling = self.shared.state() == State::Opening;
        if let Some(thread) = self.thread.take().filter(|_| !compiling) {
            let _ = thread.join();
        }
    }
}
/// Whether a view of `radius` chunks around `center` has a chunk of the tile.
fn sees(center: ChunkPos, radius: i32, corner: ChunkPos, size: [i32; 2]) -> bool {
    let meets =
        |at: i32, from: i32, size: i32| from - at <= radius && at - (from + size - 1) <= radius;
    meets(center.x, corner.x, size[0]) && meets(center.z, corner.z, size[1])
}
/// The corners of the tiles a view sees, the nearest last.
fn tiles_of(center: ChunkPos, radius: i32) -> Vec<ChunkPos> {
    let [nx, nz] = SIZE;
    let first = big(ChunkPos::new(center.x - radius, center.z - radius));
    let last = big(ChunkPos::new(center.x + radius, center.z + radius));
    let mut corners: Vec<_> = (first.x..=last.x)
        .step_by(nx as usize)
        .flat_map(|x| {
            (first.z..=last.z)
                .step_by(nz as usize)
                .map(move |z| ChunkPos::new(x, z))
        })
        .collect();
    corners.sort_by_key(|corner| {
        let (x, z) = (corner.x + nx / 2 - center.x, corner.z + nz / 2 - center.z);
        std::cmp::Reverse(i64::from(x).pow(2) + i64::from(z).pow(2))
    });
    corners
}
/// A tile by its corner and whether it is a [`SMALL`] one.
type Key = (i32, i32, bool);
fn key(job: &Job) -> Key {
    (job.corner.x, job.corner.z, job.size == SMALL)
}
/// The corner of the [`SIZE`] tile of a chunk.
fn big(pos: ChunkPos) -> ChunkPos {
    let [nx, nz] = SIZE;
    ChunkPos::new(pos.x.div_euclid(nx) * nx, pos.z.div_euclid(nz) * nz)
}
/// The tile that has `pos`: a small one first, which was asked for before the big one over it.
fn find(jobs: &HashMap<Key, Arc<Job>>, pos: ChunkPos) -> Option<Arc<Job>> {
    let small = (jobs.values()).find(|job| job.size == SMALL && job.index(pos).is_some());
    let corner = big(pos);
    small
        .or_else(|| jobs.get(&(corner.x, corner.z, false)))
        .cloned()
}

/// Compiles the program and makes tiles until the level closes or something is wrong.
fn work(
    terrain: Terrain,
    folder: &std::path::Path,
    compare: bool,
    shared: &Shared,
    jobs: &Receiver<Option<Arc<Job>>>,
) -> Result<(), Error> {
    let start = Instant::now();
    let Terrain {
        program,
        small,
        world,
        palette,
        level,
    } = terrain;
    let gpu = Gpu::get(folder)?;
    let kit = Kit::open(&gpu, program)?;
    let _ = shared.proof.set(kit.proof().clone());
    shared.comparing.store(compare || !kit.proven(), Relaxed);
    log::info!(
        "Horizon: terrain on {}, ready after {:?}{}",
        gpu.name(),
        start.elapsed(),
        if kit.proven() {
            ""
        } else {
            ", to be compared with the CPU's first"
        }
    );
    shared.set(State::Open);
    let make = |kit, small, spare| {
        let made = make_tiles(
            &world, &palette, level, kit, small, spare, compare, shared, jobs,
        );
        if let Err(why) = made {
            log::warn!("Horizon: no terrain on the GPU: {why}");
            shared.set(State::Broken);
        }
    };
    std::thread::scope(|scope| {
        // Two tiles at once: a tile's passes wait for each other, so one alone leaves the GPU part idle.
        let second = kit.twin().and_then(|twin| {
            let (small, make) = (small.clone(), &make);
            let thread = std::thread::Builder::new().name("gpu terrain".into());
            thread.spawn_scoped(scope, move || make(twin, small, true))?;
            Ok(())
        });
        if let Err(why) = second {
            log::warn!("Horizon: one terrain tile at a time: {why}");
        }
        make(kit, small, false);
    });
    Ok(())
}

/// Makes the tiles asked for with `kit`, until there are no more to come. The `spare` one of two also stops
/// when there is no memory for it, and leaves the rest to the other.
#[expect(
    clippy::too_many_arguments,
    reason = "what one of the two threads shares with the other, and its own kit and steps"
)]
fn make_tiles(
    world: &World,
    palette: &Arc<[BlockStateId]>,
    level: Level,
    mut kit: Kit,
    mut small: Vec<Step>,
    spare: bool,
    compare: bool,
    shared: &Shared,
    jobs: &Receiver<Option<Arc<Job>>>,
) -> Result<(), Error> {
    let counts = &shared.counts;
    let settle = |kit: &mut Kit| {
        if counts.wrong_chunks.load(Relaxed) > 0 {
            kit.refuse();
            return false;
        }
        if !kit.proven() && counts.compared_chunks.load(Relaxed) >= PROOF {
            kit.prove();
            shared.comparing.store(compare, Relaxed);
        }
        true
    };
    loop {
        let job = match jobs.recv_timeout(IDLE) {
            Ok(Some(job)) => job,
            // An error shows with the tile.
            Ok(None) => {
                let _ = kit.wake();
                continue;
            }
            Err(RecvTimeoutError::Timeout) => {
                kit.sleep();
                continue;
            }
            Err(RecvTimeoutError::Disconnected) => {
                settle(&mut kit);
                return Ok(());
            }
        };
        if job.tile.get().is_some() {
            continue;
        }
        if shared.closing.load(Relaxed) {
            job.finish(None);
            continue;
        }
        if !settle(&mut kit) {
            job.finish(None);
            return Err("it was not the CPU's".into());
        }
        let start = Instant::now();
        let frames = match kit.wake() {
            // The CPU makes this tile; the other thread has its memory and goes on.
            Err(why) if spare => {
                log::warn!("Horizon: one terrain tile at a time: {why}");
                job.finish(None);
                return Ok(());
            }
            frames => frames,
        };
        let made = frames.and_then(|frames| {
            tile(
                world, palette, level, &mut kit, &frames[0], &mut small, &job,
            )
        });
        counts.tiles.fetch_add(1, Relaxed);
        (counts.gpu_micros).fetch_add(start.elapsed().as_micros() as u64, Relaxed);
        match made {
            Ok(tile) => job.finish(tile),
            Err(why) => {
                shared.set(State::Broken);
                job.finish(None);
                return Err(why);
            }
        }
    }
}
/// One tile on the GPU. None when it has more structures or caves than the shaders have room for.
fn tile(
    world: &World,
    palette: &Arc<[BlockStateId]>,
    level: Level,
    kit: &mut Kit,
    frame: &Frame,
    small: &mut Vec<Step>,
    job: &Job,
) -> Result<Option<Tile>, Error> {
    let (mut heads, mut pieces) = (Vec::new(), Vec::new());
    let mut skipped = Vec::new();
    for (i, prepared) in job.prepared.iter().enumerate() {
        match &*lock(prepared) {
            Some(prepared) => {
                let (head, records) = &prepared.beard;
                heads.push((pieces.len() / 8) as u32);
                heads.extend(&head[1..]);
                pieces.extend(records);
            }
            None => {
                heads.extend([0; 12]);
                skipped.push(i);
            }
        }
    }
    if pieces.len() as u64 * 4 > PIECES {
        return Ok(None);
    }
    let [world, origins] = world.place(job.corner, job.size);
    let mut used = Vec::new();
    for (name, words) in [
        ("world", world),
        ("origins", origins),
        ("beards", heads),
        ("pieces", pieces),
    ] {
        for (to, word) in frame.words(name).iter().zip(&words) {
            to.store(*word, Relaxed);
        }
        used.push((name, words.len() as u64 * 4));
    }
    let sizes = if job.size == SMALL {
        kit.run_steps(small, frame, &used)?
    } else {
        kit.run(frame, &used)?
    };
    let packed = sizes[0] as usize / 4;
    let read = |name: &str| -> Vec<u32> {
        frame
            .words(name)
            .iter()
            .map(|word| word.load(Relaxed))
            .collect()
    };
    let overflow = read("host_counts")[10];
    if overflow != 0 {
        log::debug!("Horizon: a tile overflowed the GPU's lists ({overflow})");
        return Ok(None);
    }
    let mut info = read("host_info");
    for i in skipped {
        info[i * 2 + 1] = 1;
    }
    let words = &frame.words("host_packed")[..packed];
    Ok(Some(Tile {
        corner: job.corner,
        size: job.size,
        level,
        palette: palette.clone(),
        info,
        sections: read("host_sections"),
        heights: read("host_flat_heights"),
        biomes: read("host_biomes"),
        packed: words.iter().map(|word| word.load(Relaxed)).collect(),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The last chunk of a tile can be taken after a newer tile has taken its place.
    #[test]
    fn a_finished_tile_does_not_take_its_replacement_with_it() {
        let tiles = Tiles::default();
        let insert = || tiles.insert(&mut lock(&tiles.jobs), ChunkPos::new(0, 0), SIZE);
        let old = insert();
        // As `insert` does with the oldest finished tile when there are too many.
        lock(&tiles.jobs).remove(&key(&old));
        let new = insert();
        tiles.done(&old);
        assert!(lock(&tiles.jobs).contains_key(&key(&new)));
        assert!(lock(&tiles.ahead).asked.is_empty());
        tiles.done(&new);
        assert!(lock(&tiles.jobs).is_empty());
        assert!(lock(&tiles.ahead).asked.contains(&(0, 0)));
    }

    /// Saved chunks are never taken from their tiles, which would fill the room for tiles ahead.
    #[test]
    fn chunks_read_from_disk_make_room_for_tiles_ahead() {
        let tiles = Tiles::default();
        let center = ChunkPos::new(8, 8);
        tiles.set_view(center, 64);
        // Read before anything was asked for: the middle's tile, all of it.
        for x in 0..SIZE[0] {
            for z in 0..SIZE[1] {
                tiles.loaded(ChunkPos::new(x, z));
            }
        }
        tiles.ask_for_view();
        let jobs = || lock(&tiles.jobs).values().cloned().collect::<Vec<_>>();
        let first = jobs();
        assert_eq!(first.len(), KEPT_TILES / 2);
        assert!(first.iter().all(|job| job.index(center).is_none()));
        // One chunk of each from disk, and again: a tile counts it once.
        for job in &first {
            tiles.loaded(job.corner);
            tiles.loaded(job.corner);
            assert_eq!(job.untaken.load(Relaxed), job.chunks() - 1);
        }
        tiles.refill(&mut lock(&tiles.ahead));
        assert_eq!(jobs().len(), KEPT_TILES);
        // One that is to be made after all waits to be taken like any other.
        let job = tiles.job(ChunkPos::new(0, 0));
        assert_eq!(job.untaken.load(Relaxed), 1);
        assert!(!job.left[0].load(Relaxed));
    }

    #[test]
    fn a_view_asks_for_every_tile_it_sees_nearest_first() {
        let (center, radius) = (ChunkPos::new(-2500, 3), 35);
        let corners = tiles_of(center, radius);
        for x in center.x - radius..=center.x + radius {
            for z in center.z - radius..=center.z + radius {
                assert!(corners.contains(&big(ChunkPos::new(x, z))), "{x} {z}");
            }
        }
        assert!(corners.iter().all(|c| sees(center, radius, *c, SIZE)));
        assert_eq!(corners.last(), Some(&big(center)));
    }
}
