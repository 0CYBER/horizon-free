//! A new world's terrain, made before anyone asks for it.
//!
//! While a dedicated server still starts, most cores wait: opening a world is one thread's work
//! after another. So the generator of a new world is built as soon as its data is read, and the
//! job pool makes the proto chunks (terrain and structure starts, no features) around the spawn
//! search's origin meanwhile. [`VanillaTerrain`] takes both over when the world opens with the
//! same settings, and hands the chunks out when the streamer asks. A proto chunk depends on the
//! seed and its position alone, and features still run in vanilla's order once a player is
//! there, so the world is the same.
use horizon_core::position::ChunkPos;
use horizon_threads::jobs::{Class, PerWorker, Rank, Registration, Source, pool};
use horizon_world::worldgen::generator::{
    GeneratorData, GeneratorError, GeneratorWorker, OverworldGenerator, ProtoChunk,
};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock, PoisonError},
    time::{Duration, Instant},
};

const OVERWORLD: &str = "minecraft:overworld";

/// How long a chunk nobody asked for is kept.
const KEPT: Duration = Duration::from_secs(60);

/// After every chunk the streamer asks for.
const RANK: Rank = Rank::new(Class::Near, i64::MAX);

/// What decides a new Overworld's terrain.
pub struct NewWorld {
    pub seed: i64,
    pub preset: String,
    pub structures: bool,
    /// How many chunks around the spawn search's origin to make.
    pub radius: i32,
}

/// The generator [`Announced::start`] built, until the world opens.
struct Started {
    data: Arc<GeneratorData>,
    seed: i64,
    preset: String,
    structures: bool,
    /// The level stem it was built from.
    stem: serde_json::Value,
    ahead: Arc<Ahead>,
}

enum New {
    None,
    /// Its generator is on the way: the world's opening waits for it instead of building a second.
    Announced,
    Started(Started),
}
static NEW: Mutex<New> = Mutex::new(New::None);
static STARTED: Condvar = Condvar::new();

/// A new world whose generator is on the way. Dropped without one, the world builds its own.
pub struct Announced(NewWorld);

/// Say that `world` is about to open, before anything can open it.
pub fn announce(world: NewWorld) -> Announced {
    *lock(&NEW) = New::Announced;
    Announced(world)
}

impl Drop for Announced {
    fn drop(&mut self) {
        let mut new = lock(&NEW);
        if matches!(*new, New::Announced) {
            *new = New::None;
        }
        drop(new);
        STARTED.notify_all();
    }
}

impl Announced {
    /// Build its generator over `data` and make its first chunks on the job pool. Nothing if it
    /// can't be built: the world's opening reports why.
    pub fn start(self, data: Arc<GeneratorData>) {
        if let Some(started) = start(data, &self.0) {
            *lock(&NEW) = New::Started(started);
        }
    }
}

fn start(data: Arc<GeneratorData>, world: &NewWorld) -> Option<Started> {
    let stem = data.preset_stem(&world.preset, OVERWORLD).ok()?;
    let generator = OverworldGenerator::for_world_with_settings(
        data.clone(),
        world.seed,
        &world.preset,
        OVERWORLD,
        world.structures,
        Some(&stem),
        None,
    )
    .ok()?;
    // A superflat world has no terrain worth making early, and a mod's shape goes on by the
    // level that asks for it.
    if generator.is_flat() || generator.chunk_shaper().is_some() {
        return None;
    }
    let ahead = Ahead::start(generator, world.radius);
    Some(Started {
        data,
        seed: world.seed,
        preset: world.preset.clone(),
        structures: world.structures,
        stem,
        ahead,
    })
}

/// The chunks made ahead, if they are this level's: the same data, seed and settings.
/// Whatever was started ends here otherwise.
pub(super) fn take(
    data: &Arc<GeneratorData>,
    seed: i64,
    preset: &str,
    dimension: &str,
    structures: bool,
    saved_stem: Option<&serde_json::Value>,
    regions: bool,
) -> Option<Arc<Ahead>> {
    if dimension != OVERWORLD {
        return None;
    }
    let mut new = lock(&NEW);
    while matches!(*new, New::Announced) {
        new = STARTED.wait(new).unwrap_or_else(PoisonError::into_inner);
    }
    let New::Started(started) = std::mem::replace(&mut *new, New::None) else {
        return None;
    };
    drop(new);
    let same = Arc::ptr_eq(data, &started.data)
        && started.seed == seed
        && started.structures == structures
        && !regions
        && match saved_stem {
            Some(stem) => *stem == started.stem,
            None => started.preset == preset,
        };
    same.then_some(started.ahead)
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

enum Slot {
    /// A worker makes it now.
    Making,
    Ready(Box<ProtoChunk>),
}

/// The job that looks for the origin, which fills the queue.
#[derive(PartialEq)]
enum Search {
    Waiting,
    Running,
    Done,
}

struct State {
    search: Search,
    /// The chunks still to make, nearest to the origin first.
    queue: VecDeque<(i32, i32)>,
    slots: HashMap<(i32, i32), Slot>,
    /// The chunks asked for before the queue was there: their callers make them.
    asked: HashSet<(i32, i32)>,
    /// A chunk was handed out: a player is there.
    taken: bool,
    /// Nobody needs them any more.
    ended: bool,
}

/// The chunks made ahead of one level.
pub(super) struct Ahead {
    jobs: Arc<Jobs>,
    /// The jobs end with this.
    _registration: Registration,
}

struct Jobs {
    generator: OverworldGenerator,
    workers: PerWorker<GeneratorWorker>,
    began: Instant,
    radius: i32,
    /// The spawn search's origin, once the first job has found it.
    origin: OnceLock<Result<ChunkPos, GeneratorError>>,
    state: Mutex<State>,
    made: Condvar,
}

impl Ahead {
    fn start(generator: OverworldGenerator, radius: i32) -> Arc<Self> {
        let jobs = Arc::new(Jobs {
            generator,
            workers: PerWorker::new(pool().threads()),
            began: Instant::now(),
            radius,
            origin: OnceLock::new(),
            state: Mutex::new(State {
                search: Search::Waiting,
                queue: VecDeque::new(),
                slots: HashMap::new(),
                asked: HashSet::new(),
                taken: false,
                ended: false,
            }),
            made: Condvar::new(),
        });
        let mut registration = pool().register(jobs.clone());
        // One of the level's own jobs may hold its last reference: don't wait for this one's.
        registration.leave_running();
        Arc::new(Self {
            jobs,
            _registration: registration,
        })
    }
    pub(super) fn generator(&self) -> &OverworldGenerator {
        &self.jobs.generator
    }
    /// `ChunkGenerator.getOrigin`, waiting for the job that looks for it.
    pub(super) fn origin(&self) -> Option<ChunkPos> {
        self.jobs.origin().as_ref().ok().copied()
    }
    /// The chunk at `key` if it was made ahead, waiting for a worker that is on it.
    pub(super) fn take(&self, key: (i32, i32)) -> Option<Box<ProtoChunk>> {
        let mut state = lock(&self.jobs.state);
        while let Some(Slot::Making) = state.slots.get(&key) {
            state = self
                .jobs
                .made
                .wait(state)
                .unwrap_or_else(PoisonError::into_inner);
        }
        if let Some(Slot::Ready(chunk)) = state.slots.remove(&key) {
            state.taken = true;
            return Some(chunk);
        }
        // The caller makes it.
        if state.search == Search::Done {
            state.queue.retain(|&at| at != key);
        } else {
            state.asked.insert(key);
        }
        None
    }
    /// The workers have nothing to do: if a player's view is loaded, nobody needs the rest.
    pub(super) fn all_idle(&self) {
        if lock(&self.jobs.state).taken {
            self.end();
        } else {
            self.end_if_old();
        }
    }
    /// Drop what nobody asked for in [`KEPT`].
    pub(super) fn end_if_old(&self) {
        if self.jobs.began.elapsed() >= KEPT {
            self.end();
        }
    }
    /// How many chunks wait to be asked for, once all are made.
    #[cfg(test)]
    pub(super) fn made(&self) -> usize {
        let mut state = lock(&self.jobs.state);
        loop {
            let ready = state
                .slots
                .values()
                .filter(|slot| matches!(slot, Slot::Ready(_)))
                .count();
            if state.search == Search::Done && state.queue.is_empty() && ready == state.slots.len()
            {
                return ready;
            }
            state = self
                .jobs
                .made
                .wait_timeout(state, Duration::from_millis(50))
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
    }
    pub(super) fn end(&self) {
        let mut state = lock(&self.jobs.state);
        state.ended = true;
        if state.search == Search::Waiting {
            state.search = Search::Done;
        }
        state.queue = VecDeque::new();
        state.asked = HashSet::new();
        state.slots.retain(|_, slot| matches!(slot, Slot::Making));
    }
}

/// Clears the chunk being made if that panicked, so nobody waits for it for ever.
struct Making<'a>(&'a Jobs, (i32, i32));
impl Drop for Making<'_> {
    fn drop(&mut self) {
        let mut state = lock(&self.0.state);
        if matches!(state.slots.get(&self.1), Some(Slot::Making)) {
            state.slots.remove(&self.1);
        }
        drop(state);
        self.0.made.notify_all();
    }
}

impl Jobs {
    fn origin(&self) -> &Result<ChunkPos, GeneratorError> {
        self.origin.get_or_init(|| self.generator.origin())
    }
}

impl Source for Jobs {
    fn next(&self) -> Option<Rank> {
        let state = lock(&self.state);
        (state.search == Search::Waiting || !state.queue.is_empty()).then_some(RANK)
    }
    fn queued(&self) -> usize {
        let state = lock(&self.state);
        // One job looks for the origin.
        state.queue.len() + usize::from(state.search == Search::Waiting)
    }
    fn run(&self, worker: usize) -> bool {
        let search = {
            let mut state = lock(&self.state);
            let waiting = state.search == Search::Waiting;
            if waiting {
                state.search = Search::Running;
            }
            waiting
        };
        if search {
            let origin = self.origin();
            let mut state = lock(&self.state);
            let asked = std::mem::take(&mut state.asked);
            if let Ok(origin) = origin
                && !state.ended
            {
                state.queue = around(*origin, self.radius);
                state.queue.retain(|at| !asked.contains(at));
            }
            state.search = Search::Done;
            drop(state);
            pool().notify_all();
            return true;
        }
        let Some(key) = ({
            let mut state = lock(&self.state);
            let key = state.queue.pop_front();
            if let Some(key) = key {
                state.slots.insert(key, Slot::Making);
            }
            key
        }) else {
            return false;
        };
        let making = Making(self, key);
        let chunk = self.workers.with(
            worker,
            || self.generator.worker(),
            |worker| worker.generate_proto(ChunkPos::new(key.0, key.1)),
        );
        // One that failed is made again when it is asked for, which reports why.
        if let Ok(chunk) = chunk {
            let mut state = lock(&self.state);
            if !state.ended {
                state.slots.insert(key, Slot::Ready(Box::new(chunk)));
            }
        }
        drop(making);
        true
    }
    fn idle(&self, worker: usize) {
        self.workers.clear(worker);
    }
}

/// The chunks within `radius` of `origin`, nearest first.
fn around(origin: ChunkPos, radius: i32) -> VecDeque<(i32, i32)> {
    let mut near: Vec<(i32, (i32, i32))> = (-radius..=radius)
        .flat_map(|dx| (-radius..=radius).map(move |dz| (dx, dz)))
        .map(|(dx, dz)| (dx * dx + dz * dz, (origin.x + dx, origin.z + dz)))
        .filter(|&(distance, _)| distance <= radius * radius)
        .collect();
    near.sort_unstable();
    near.into_iter().map(|(_, at)| at).collect()
}
