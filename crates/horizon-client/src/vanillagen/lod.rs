//! Speculative decoration is isolated from gameplay and never writes normal saves.
use super::*;
use crate::{
    fast_hash::{FxHashMap, FxHashSet},
    lod::{Column, Span, Surface, packed_columns::PackedColumns},
    streaming::LodDetail,
};
use horizon_world::{
    chunk::BlockState,
    heightmap::HeightmapState,
    registry::BlockStateId,
    worldgen::{
        decoration_order::vanilla_order,
        generator::{GenBlockStates, GeneratorError},
    },
};
use std::{
    collections::VecDeque,
    sync::{
        Condvar, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
};

mod columns;
mod islands;
mod protos;
mod vegetation;
use columns::{DrawnStates, columns};
use islands::EndIslands;
use protos::Protos;
use vegetation::Vegetation;
const CACHE: usize = 1024;
/// What `CACHE` shrinks to when the machine is short of memory (`horizon_threads::memory_budget`).
const MIN_CACHE: usize = 128;
/// Chunks waiting for decoration: enough batches to keep every thread busy.
const REQUESTS: usize = 1024;
/// Chunks a side a decoration batch emits. Each needs a two-chunk border of
/// proto chunks, which the batch shares: 4 built four protos per chunk, 8
/// builds 2.25, and the protos (noise, surface) are most of far decoration.
/// Batches side by side share theirs too (`Protos`).
const BATCH: i32 = 8;
/// How much farther than the nearest chunk a batch may be and still go first, for the protos
/// it finds ready, in blocks. The far terrain fills in rings: strictly nearest first, the next
/// batch is seldom beside one just built.
const AHEAD: f64 = (BATCH * 16) as f64;
/// How long the threads keep protos with nothing to build.
const KEEP_PROTOS: std::time::Duration = std::time::Duration::from_secs(2);
fn batch_origin((x, z): (i32, i32)) -> (i32, i32) {
    (x.div_euclid(BATCH) * BATCH, z.div_euclid(BATCH) * BATCH)
}
#[derive(Default)]
struct Requests {
    chunks: FxHashSet<(i32, i32)>,
    center: [i32; 2],
    /// The batches the decoration threads are working on.
    current: FxHashSet<(i32, i32)>,
    finished: FxHashSet<(i32, i32)>,
}
impl Requests {
    /// What the far terrain wants built now (`Builder::request`): the chunks
    /// it draws without their detail, nearest `center` first, as
    /// `Lod::request_detail` asks for them, without those being built or
    /// built already. They replace the ones asked for before: what an earlier
    /// request had and this one leaves out is behind the player, out of view,
    /// or under the near chunks. Kept, it was built first, being the nearest,
    /// while the columns ahead waited: flying at 40 blocks a second, two thirds
    /// of the far columns built had been left behind by the time they were.
    fn ask(&mut self, chunks: &[(i32, i32)], center: [i32; 2]) {
        // Short of memory (`horizon_threads::memory_budget`) fewer wait: a batch of chunks at the least.
        let limit =
            horizon_threads::memory_budget::scaled(REQUESTS, BATCH as usize * BATCH as usize);
        self.ask_up_to(chunks, center, limit);
    }
    /// `ask`, keeping the `limit` chunks nearest `center` at most.
    fn ask_up_to(&mut self, chunks: &[(i32, i32)], center: [i32; 2], limit: usize) {
        self.center = center;
        self.chunks.clear();
        for &key in chunks {
            if !self.current.contains(&batch_origin(key)) && !self.finished.contains(&key) {
                self.chunks.insert(key);
            }
        }
        if self.chunks.len() > limit {
            let mut sorted: Vec<_> = self.chunks.iter().copied().collect();
            sorted.sort_unstable_by_key(|&key| (distance(key, center), key));
            self.chunks = sorted.into_iter().take(limit).collect();
        }
    }
    /// The batch to build next: of those no more than [`AHEAD`] beyond the nearest chunk, the one
    /// with the most protos `ready`, then the nearest.
    fn next(&self, ready: impl Fn((i32, i32)) -> usize) -> Option<(i32, i32)> {
        let mut batches = FxHashMap::<(i32, i32), (i64, (i32, i32))>::default();
        for &key in &self.chunks {
            let near = (distance(key, self.center), key);
            let batch = batches.entry(batch_origin(key)).or_insert(near);
            *batch = near.min(*batch);
        }
        let nearest = batches.values().map(|&(distance, _)| distance).min()?;
        let reach = (nearest as f64).sqrt() + AHEAD;
        (batches.into_iter())
            .filter(|&(_, (distance, _))| (distance as f64).sqrt() <= reach)
            .min_by_key(|&(origin, near)| (std::cmp::Reverse(ready(origin)), near))
            .map(|(origin, _)| origin)
    }
}
struct Shared {
    requests: Mutex<Requests>,
    /// Locked after `requests` where both are.
    protos: Mutex<Protos>,
    wake: Condvar,
    stop: AtomicBool,
}
fn distance((x, z): (i32, i32), center: [i32; 2]) -> i64 {
    let dx = i64::from(x * 16 + 8 - center[0]);
    let dz = i64::from(z * 16 + 8 - center[1]);
    dx * dx + dz * dz
}
/// The level the far decoration threads generate: built once, by whichever thread asks first
/// (the others wait for it), then handed out as siblings.
#[derive(Default)]
struct FarLevel {
    template: std::sync::OnceLock<Result<OverworldGenerator, String>>,
    drawn: std::sync::OnceLock<DrawnStates>,
}
impl FarLevel {
    /// A generator of the far level with structure starts of its own.
    fn generator(&self, terrain: &VanillaTerrain) -> Result<OverworldGenerator, String> {
        self.template
            .get_or_init(|| far_generator(terrain).map_err(|error| error.to_string()))
            .as_ref()
            .map(OverworldGenerator::sibling)
            .map_err(Clone::clone)
    }
    fn drawn(&self, terrain: &VanillaTerrain) -> &DrawnStates {
        (self.drawn).get_or_init(|| DrawnStates::new(terrain.generator.data()))
    }
}
/// A generator for far decoration, built again as the level's own was (its saved stem, regions and
/// `generate_structures`) but never gameplay's.
fn far_generator(terrain: &VanillaTerrain) -> Result<OverworldGenerator, GeneratorError> {
    let level = &terrain.generator;
    level
        .reseeded(terrain.seed)
        .unwrap_or_else(|| Ok(level.sibling()))
}
struct Builder {
    shared: Arc<Shared>,
    results: mpsc::Receiver<LodDetail>,
    threads: Vec<thread::JoinHandle<()>>,
}
impl Builder {
    fn new(terrain: Arc<VanillaTerrain>, background: bool) -> Self {
        let shared = Arc::new(Shared {
            requests: Mutex::new(Requests::default()),
            protos: Mutex::new(Protos::default()),
            wake: Condvar::new(),
            stop: AtomicBool::new(false),
        });
        let (tx, results) = mpsc::channel();
        // Idle priority: decoration only takes time the near chunks, the
        // ticks and the frame leave, so more cores can share it: a third of
        // the threads, rounded up (a 4-thread machine's one thread left idle
        // time while the far trees and structures came in).
        let mut count = horizon_threads::worker_count().div_ceil(3).clamp(1, 12);
        if let Some(cap) = horizon_threads::far_thread_cap() {
            // Half the far cap: decoration is the heaviest far pool.
            count = count.min(cap.div_ceil(2).max(1));
        }
        // The first thread to start builds the level, the others wait for it.
        let level = Arc::new(FarLevel::default());
        let threads = (0..count)
            .map(|_| {
                Self::spawn(
                    terrain.clone(),
                    shared.clone(),
                    level.clone(),
                    tx.clone(),
                    background,
                )
            })
            .collect();
        Self {
            shared,
            results,
            threads,
        }
    }
    fn spawn(
        terrain: Arc<VanillaTerrain>,
        worker: Arc<Shared>,
        level: Arc<FarLevel>,
        tx: mpsc::Sender<LodDetail>,
        background: bool,
    ) -> thread::JoinHandle<()> {
        horizon_guest_stack::builder()
            .name("Far decoration".into())
            .spawn(move || {
                if background {
                    horizon_threads::idle_current();
                }
                // A superflat world's far ring is its flat ground (`FlatTerrain::lod_surface`);
                // a normal overworld rebuilt here would draw hills, oceans and trees.
                if !terrain.noise_ground() {
                    worker.stop.store(true, Ordering::Relaxed);
                    return;
                }
                // Structure pieces have mutable one-shot placement flags. Sharing
                // gameplay's seeded pipeline would consume its chests/spawners; so does
                // sharing one far generator's structure starts between threads, which
                // `sibling` keeps apart while the samplers, tables and caches are shared.
                let generator = match level.generator(&terrain) {
                    Ok(generator) => generator,
                    Err(error) => {
                        log::warn!("Horizon: far decoration unavailable: {error}");
                        worker.stop.store(true, Ordering::Relaxed);
                        return;
                    }
                };
                let drawn = level.drawn(&terrain);
                let mut state = generator.worker();
                loop {
                    // The level's alias, taken again for each batch: it is given when the level
                    // opens, after the builders may have started.
                    let alias = terrain.alias();
                    state.set_alias(alias.clone());
                    let key = {
                        let mut requests = worker.requests.lock().unwrap();
                        // A request with nothing to build wakes the threads too: it does not
                        // keep the protos any longer.
                        let idle = std::time::Instant::now();
                        while requests.chunks.is_empty() && !worker.stop.load(Ordering::Relaxed) {
                            if worker.protos.lock().unwrap().is_empty() {
                                requests = worker.wake.wait(requests).unwrap();
                                continue;
                            }
                            let left = KEEP_PROTOS.saturating_sub(idle.elapsed());
                            if left.is_zero() {
                                worker.protos.lock().unwrap().clear();
                                continue;
                            }
                            requests = worker.wake.wait_timeout(requests, left).unwrap().0;
                        }
                        if worker.stop.load(Ordering::Relaxed) {
                            break;
                        }
                        // The pressure may have risen since these were asked for: nothing
                        // more is started, and the far terrain asks again later.
                        if horizon_threads::memory_budget::pressure()
                            == horizon_threads::memory_budget::Pressure::Critical
                        {
                            requests.chunks.clear();
                            worker.protos.lock().unwrap().clear();
                            continue;
                        }
                        let protos = worker.protos.lock().unwrap();
                        let origin = requests
                            .next(|origin| protos.ready(origin))
                            .expect("a chunk waits");
                        drop(protos);
                        requests.chunks.retain(|&key| batch_origin(key) != origin);
                        requests.current.insert(origin);
                        origin
                    };
                    let shaper = generator.chunk_shaper().map(|s| &**s);
                    let result = decorated_batch(
                        &mut state,
                        &alias,
                        key,
                        BATCH,
                        shaper,
                        Some(&worker.protos),
                        &worker.stop,
                        |chunk| {
                            let pos = chunk.position();
                            let key = (pos.x, pos.z);
                            worker.requests.lock().unwrap().finished.insert(key);
                            let columns =
                                columns(chunk, drawn, &terrain.biome_map, &terrain.dimension);
                            if tx.send((key, columns)).is_err() {
                                worker.stop.store(true, Ordering::Relaxed);
                            }
                        },
                    );
                    worker.requests.lock().unwrap().current.remove(&key);
                    match result {
                        Ok(_) => {}
                        Err(error) => {
                            log::warn!(
                                "Horizon: far decoration failed at {} {}: {error}",
                                key.0,
                                key.1
                            );
                            worker.stop.store(true, Ordering::Relaxed);
                            break;
                        }
                    }
                }
                // Nothing is built any more, though the builder may stay.
                worker.protos.lock().unwrap().clear();
            })
            .expect("far decoration worker")
    }
    fn request(&self, chunks: &[(i32, i32)], center: [i32; 2]) {
        if self.shared.stop.load(Ordering::Relaxed) {
            return;
        }
        if horizon_threads::memory_budget::pressure()
            == horizon_threads::memory_budget::Pressure::Critical
        {
            // Out of memory: what the threads have not started is dropped, and nothing new waits
            // for them. The chunks come back when the pressure eases and the far terrain asks again.
            self.shared.requests.lock().unwrap().chunks.clear();
            return;
        }
        self.shared.requests.lock().unwrap().ask(chunks, center);
        self.shared.wake.notify_all();
    }
}
impl Drop for Builder {
    fn drop(&mut self) {
        // Under the lock the threads check it with: one between its check and
        // its wait missed the wake, and closing the world waited forever.
        let requests = self.shared.requests.lock();
        self.shared.stop.store(true, Ordering::Relaxed);
        drop(requests);
        self.shared.wake.notify_all();
        for thread in self.threads.drain(..) {
            let _ = thread.join();
        }
    }
}

/// Share the two-chunk terrain halo and one-chunk feature halo across adjacent
/// targets. Emit each target only after all nine feature centers have run.
/// These proto chunks never enter World, lighting or normal save queues. A level's chunk shaper
/// goes over each chunk as the real ones get it: on the terrain before decoration reads it, and
/// again before the chunk is drawn, over what features wrote. `protos`: what the batches around
/// share of the halo.
fn decorated_batch(
    worker: &mut GeneratorWorker,
    alias: &horizon_core::chunk_alias::LevelAlias,
    origin: (i32, i32),
    size: i32,
    shaper: Option<&dyn horizon_core::chunk_shape::ChunkShaper>,
    protos: Option<&Mutex<Protos>>,
    stop: &AtomicBool,
    mut emit: impl FnMut(&ProtoChunk),
) -> Result<FxHashMap<(i32, i32), ProtoChunk>, GeneratorError> {
    // Each region starts afresh; flags from a previous speculative structure
    // placement must not suppress blocks in this region.
    worker.forget_structure_starts();
    // Not where a chunk may stand for another one across an aliased edge.
    let protos = protos.filter(|_| !alias.is_some() && worker.repeats_terrain());
    let mut chunks = FxHashMap::default();
    for dx in -2..size + 2 {
        for dz in -2..size + 2 {
            if stop.load(Ordering::Relaxed) {
                return Ok(FxHashMap::default());
            }
            let key = (origin.0 + dx, origin.1 + dz);
            let kept = protos.and_then(|protos| protos.lock().unwrap().take(key));
            let mut chunk = match kept {
                Some(mut chunk) => {
                    worker.renew_structure_starts(&mut chunk);
                    chunk
                }
                None => {
                    // As the level generates it: across an aliased edge a chunk is its stored one.
                    let chunk = super::proto_at(worker, alias, key)?;
                    if let Some(protos) = protos {
                        protos.lock().unwrap().keep(&chunk);
                    }
                    chunk
                }
            };
            if let Some(shaper) = shaper {
                chunk.shape(shaper);
            }
            chunks.insert(key, chunk);
        }
    }
    let mut remaining: FxHashMap<_, u8> = (0..size)
        .flat_map(|x| (0..size).map(move |z| ((origin.0 + x, origin.1 + z), 9)))
        .collect();
    let center = (origin.0 + size / 2, origin.1 + size / 2);
    for (x, z) in vanilla_order(center, size / 2)
        .into_iter()
        .filter(|&(x, z)| {
            x >= origin.0 - 1 && x <= origin.0 + size && z >= origin.1 - 1 && z <= origin.1 + size
        })
    {
        if stop.load(Ordering::Relaxed) {
            return Ok(FxHashMap::default());
        }
        let mut region: [ProtoChunk; 9] = std::array::from_fn(|i| {
            chunks
                .remove(&(x + i as i32 % 3 - 1, z + i as i32 / 3 - 1))
                .expect("generated neighborhood")
        });
        if alias.is_some() {
            super::place_across_edges(worker, &mut region, alias);
        }
        worker.decorate(&mut region)?;
        for chunk in region {
            let pos = chunk.position();
            chunks.insert((pos.x, pos.z), chunk);
        }
        for dx in -1..=1 {
            for dz in -1..=1 {
                let key = (x + dx, z + dz);
                if let Some(left) = remaining.get_mut(&key) {
                    *left -= 1;
                    if *left == 0 {
                        let chunk = chunks.get_mut(&key).expect("generated target");
                        if let Some(shaper) = shaper {
                            chunk.shape(shaper);
                        }
                        emit(chunk);
                    }
                }
            }
        }
    }
    assert!(
        remaining.values().all(|&left| left == 0),
        "incomplete far decoration halo"
    );
    Ok(chunks)
}

#[cfg(test)]
fn decorated_region(
    worker: &mut GeneratorWorker,
    center: (i32, i32),
    stop: &AtomicBool,
) -> Result<Option<ProtoChunk>, GeneratorError> {
    Ok(decorated_batch(
        worker,
        &Default::default(),
        center,
        1,
        None,
        None,
        stop,
        |_| {},
    )?
    .remove(&center))
}
/// How much of its own dampening a run records, for [`shade_sky`]. Either
/// way the light it passes on to the spans under it is the same, so seabeds
/// and the ground under canopies are lit identically.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Dampening {
    /// A span a level, as a real chunk's light has them. A column that
    /// `Column::reduced` merges with its neighbours needs this: a reduction
    /// takes the brightest light of each slice it merges, so one bright span
    /// for a whole sea lit its bed as brightly as its surface.
    PerLevel,
    /// One span for the run, lit as its top is. A previewed column already
    /// stands for a whole far cell and is never reduced against neighbouring
    /// columns, so nothing merges a run with the bed under it, and the levels
    /// between its top and its bottom reach no face that is drawn: the spans
    /// inside a run have neither a top nor a bottom face (`hides` matches on
    /// state, not light), and the side of a run is exposed at its top, where
    /// the light is the run's brightest -- below that the neighbour hides it,
    /// and above it `add_side` raises the light to the neighbour's own sky.
    ///
    /// Over real seed-1234 terrain, nine tiles each at levels 0, 2, 4 and 6,
    /// `PerLevel` leaves 18.7, 12.3, 12.0 and 12.6 spans a column where the
    /// runs themselves are 4.1 to 4.5: 64% to 78% of every stored far span
    /// was a gradient step, and a sea 15 blocks deep or more spent 16 spans
    /// on one.
    PerRun,
}
/// Skylight as it reaches the top of each span straight down from the sky:
/// fluids and leaves take a level per block, as vanilla's dampening does.
/// Full skylight everywhere lit seabeds and the ground under canopies as if
/// they stood in the open.
// ponytail: straight down only. Solid blocks take none, though vanilla's
// stop it: the faces under them that far terrain shows are cliffs and
// overhangs, which vanilla lights sideways from the open air, and they went
// black. The lighting engine for exact light.
fn shade_sky(column: &mut Column, states: &GenBlockStates, dampening: Dampening) {
    shade_runs(
        column,
        |id| {
            let state = states.get(id);
            // A solid block stops no light here, as the note above says; a
            // fluid or leaves take a level a block.
            !(state.motion && state.no_leaves)
        },
        dampening,
    );
}
/// [`shade_sky`] over a predicate rather than the generator's block states,
/// which have no constructor outside `horizon-world`.
fn shade_runs(column: &mut Column, dampens: impl Fn(BlockStateId) -> bool, dampening: Dampening) {
    let mut sky = 15u32;
    let mut shaded = Vec::with_capacity(column.spans.len());
    for span in column.spans.iter().rev() {
        let lit = |min, max, sky: u32| Span {
            min,
            max,
            light: (span.light & !0xf0) | (sky << 4) as u16,
            ..*span
        };
        if !dampens(span.state) {
            shaded.push(lit(span.min, span.max, sky));
            continue;
        }
        if dampening == Dampening::PerRun {
            shaded.push(lit(span.min, span.max, sky));
            // What the per-level walk below leaves, so the spans under the
            // run are lit the same either way.
            let height = i32::from(span.max) - i32::from(span.min);
            sky = sky.saturating_sub(height.max(0) as u32);
            continue;
        }
        let mut top = span.max;
        while top > span.min {
            let bottom = if sky == 0 { span.min } else { top - 1 };
            shaded.push(lit(bottom, top, sky));
            sky = sky.saturating_sub((top - bottom) as u32);
            top = bottom;
        }
    }
    shaded.reverse();
    column.spans = shaded.into();
}

/// A wide cell's column is one point of the terrain: a cave, an overhang's
/// lip or the water an aquifer-less sample puts in caves under sea level stood
/// for the whole cell, a slab hanging over air or a band of water in a cliff
/// once its neighbours were lower. Under the top solid span the column is
/// ground: gaps take the span below, buried fluids the ground under them.
fn fill_under_surface(column: &mut Column, fluid: impl Fn(BlockStateId) -> bool) {
    let Some(top) = column.spans.iter().rposition(|span| !fluid(span.state)) else {
        return;
    };
    let Some(ground) = column.spans[..=top].iter().find(|span| !fluid(span.state)) else {
        return;
    };
    let mut state = ground.state;
    let mut filled = Column {
        surface: column.surface,
        spans: crate::lod::Spans::with_capacity(column.spans.len()),
    };
    for (index, &span) in column.spans.iter().enumerate() {
        let mut span = span;
        if index <= top {
            if fluid(span.state) {
                span.state = state;
            } else {
                state = span.state;
            }
            if let Some(below) = filled.spans.last_mut()
                && below.max < span.min
            {
                below.max = span.min;
            }
        }
        filled.push(span);
    }
    *column = filled;
}

/// A whole tile inside visited chunks needs no density work at all. This
/// used to evaluate the lattice first and throw all of it away in the per-cell
/// cache check below.
fn cached_grid(
    cache: &FxHashMap<(i32, i32), PackedColumns>,
    x: i32,
    z: i32,
    width: i32,
    side: usize,
) -> Option<Vec<Column>> {
    if width > 16 || cache.is_empty() {
        return None;
    }
    let at = |cell: usize| {
        (
            x + (cell % side) as i32 * width,
            z + (cell / side) as i32 * width,
        )
    };
    let chunk = |cell: usize| {
        let (wx, wz) = at(cell);
        (wx >> 4, wz >> 4)
    };
    if !(0..side * side).all(|cell| cache.contains_key(&chunk(cell))) {
        return None;
    }
    let mut unpacked = FxHashMap::default();
    let reduced = |cell: usize| {
        let (wx, wz) = at(cell);
        let key = chunk(cell);
        let columns = unpacked.entry(key).or_insert_with(|| cache[&key].unpack());
        Column::reduced(
            columns,
            (wx & 15) as usize,
            (wz & 15) as usize,
            width as usize,
        )
    };
    Some((0..side * side).map(reduced).collect())
}

pub(super) struct VanillaLodSampler {
    generator: Arc<VanillaTerrain>,
    worker: GeneratorWorker,
    builder: Option<Builder>,
    vegetation: Arc<Vegetation>,
    islands: EndIslands,
    /// Grass under snow, whose sides are white at the top.
    snowy_grass: Option<BlockStateId>,
    /// Generated chunks, to answer for again without generating them: only the sampler with the
    /// builder fills it, the sampling threads' stay empty.
    cache: FxHashMap<(i32, i32), PackedColumns>,
    order: VecDeque<(i32, i32)>,
    details: Vec<LodDetail>,
    /// Reduced far detail: `lod_grid` approximates wide cells.
    approximate: bool,
}
impl VanillaLodSampler {
    pub(super) fn new(generator: Arc<VanillaTerrain>) -> Self {
        let worker = generator.generator.worker();
        let builder = Some(Builder::new(generator.clone(), true));
        let vegetation = Arc::new(Vegetation::new(
            generator.generator.data(),
            &generator.biome_map,
            generator.seed,
        ));
        let islands = EndIslands::new(generator.clone());
        let snowy_grass = generator.generator.data().registry().id(&BlockState {
            name: "minecraft:grass_block".into(),
            properties: [("snowy".into(), "true".into())].into(),
        });
        Self {
            generator,
            worker,
            builder,
            vegetation,
            islands,
            snowy_grass,
            cache: FxHashMap::default(),
            order: VecDeque::new(),
            details: Vec::new(),
            approximate: false,
        }
    }
}
impl LodSampler for VanillaLodSampler {
    fn fork(&self) -> Option<Box<dyn LodSampler>> {
        Some(Box::new(Self {
            generator: self.generator.clone(),
            worker: self.generator.generator.worker(),
            builder: None,
            vegetation: self.vegetation.clone(),
            islands: self.islands.fork(),
            snowy_grass: self.snowy_grass,
            cache: FxHashMap::default(),
            order: VecDeque::new(),
            details: Vec::new(),
            approximate: self.approximate,
        }))
    }
    fn set_approximate(&mut self, approximate: bool) {
        self.approximate = approximate;
    }
    fn request_detail(&mut self, chunks: &[(i32, i32)], center: [i32; 2]) {
        let mut missing = Vec::new();
        for &key in chunks {
            if let Some(columns) = self.cache.get(&key) {
                self.details.push((key, columns.unpack()));
            } else {
                missing.push(key);
            }
        }
        if let Some(builder) = &self.builder {
            builder.request(&missing, center);
        }
    }
    fn drain_details(&mut self) -> Vec<LodDetail> {
        let Some(builder) = &self.builder else {
            return std::mem::take(&mut self.details);
        };
        while let Ok((key, columns)) = builder.results.try_recv() {
            if !self.cache.contains_key(&key) {
                self.order.push_back(key);
            }
            self.cache.insert(key, PackedColumns::new(&columns));
            self.details.push((key, columns));
        }
        // Also with nothing new: the limit shrinks when the machine runs short of memory.
        let cache_limit = horizon_threads::memory_budget::scaled(CACHE, MIN_CACHE);
        while self.cache.len() > cache_limit {
            let Some(old) = self.order.pop_front() else {
                break;
            };
            self.cache.remove(&old);
            builder
                .shared
                .requests
                .lock()
                .unwrap()
                .finished
                .remove(&old);
        }
        std::mem::take(&mut self.details)
    }
    fn sample(&mut self, x: i32, z: i32) -> Option<Surface> {
        self.column(x, z).surface
    }
    fn column(&mut self, x: i32, z: i32) -> Column {
        self.reduced_column(x, z, 1)
    }
    fn reduced_column(&mut self, x: i32, z: i32, width: i32) -> Column {
        if width <= 16
            && let Some(columns) = self.cache.get(&(x >> 4, z >> 4))
        {
            return Column::reduced(
                &columns.unpack(),
                (x & 15) as usize,
                (z & 15) as usize,
                width as usize,
            );
        }
        self.grid(x, z, width, 1).pop().unwrap_or_default()
    }
    fn grid(&mut self, x: i32, z: i32, width: i32, side: usize) -> Vec<Column> {
        if let Some(columns) = cached_grid(&self.cache, x, z, width, side) {
            return columns;
        }
        let samples =
            match self
                .worker
                .lod_grid(x + width / 2, z + width / 2, width, side, self.approximate)
            {
                Ok(samples) => samples,
                Err(error) => {
                    log::warn!("Horizon: direct far sampling failed: {error}");
                    return vec![Column::default(); side * side];
                }
            };
        let mut unpacked = FxHashMap::default();
        samples
            .into_iter()
            .enumerate()
            .map(|(index, (surface, spans))| {
                let (wx, wz) = (
                    x + (index % side) as i32 * width,
                    z + (index / side) as i32 * width,
                );
                let key = (wx >> 4, wz >> 4);
                if width <= 16
                    && let Some(columns) = self.cache.get(&key)
                {
                    return Column::reduced(
                        unpacked.entry(key).or_insert_with(|| columns.unpack()),
                        (wx & 15) as usize,
                        (wz & 15) as usize,
                        width as usize,
                    );
                }
                self.preview_column(wx + width / 2, wz + width / 2, width, surface, spans)
            })
            .collect()
    }
}
impl VanillaLodSampler {
    fn preview_column(
        &mut self,
        x: i32,
        z: i32,
        width: i32,
        surface: Option<SurfaceSample>,
        spans: Vec<(i32, i32, BlockStateId)>,
    ) -> Column {
        let snows = surface.is_some_and(|sample| sample.snows);
        let surface = surface.map(|sample| self.generator.client_surface(sample));
        let biome = surface.map_or(0, |surface| surface.biome);
        let registry = self.generator.generator.data().registry();
        let mut column = Column {
            surface,
            spans: crate::lod::Spans::new(),
        };
        for (min, max, state) in spans.into_iter().rev() {
            column.push(Span {
                min: min as i16,
                max: max as i16,
                state,
                biome,
                light: if self.generator.dimension == "minecraft:the_nether" {
                    0
                } else {
                    240
                } | if registry
                    .state(state)
                    .is_some_and(|s| s.name == "minecraft:lava")
                {
                    15 << 12
                } else {
                    0
                },
            });
        }
        let nether = self.generator.dimension == "minecraft:the_nether";
        let light = if nether { 0 } else { 240 };
        if width > 1 && self.generator.dimension == "minecraft:overworld" {
            let states = self.generator.generator.data().block_states();
            fill_under_surface(&mut column, |state| states.get(state).has_fluid());
        }
        if self.generator.previews_vegetation() {
            self.vegetation.apply(&mut column, x, z, width, light);
        }
        self.islands.apply(&mut column, x, z, width, light);
        if !nether {
            shade_sky(
                &mut column,
                self.generator.generator.data().block_states(),
                Dampening::PerRun,
            );
        }
        // The snow generation lays last, on the ground or the trees over it.
        if snows && let Some(top) = column.spans.last_mut() {
            let name = registry.state(top.state).map_or("", |s| s.name.as_str());
            if name == "minecraft:grass_block" {
                top.state = self.snowy_grass.unwrap_or(top.state);
            }
            // As `minecraft:cannot_support_snow_layer` has it.
            let holds = name != "minecraft:ice";
            column.mark_snow(|_| holds);
        }
        column
    }
}

#[cfg(test)]
mod tests {
    use horizon_world::native_load_context::DataLoadOrigin;
    /// `columns` with a table of its own.
    fn columns(chunk: &ProtoChunk, biome_map: &[u16], dimension: &str) -> Arc<[Column; 256]> {
        super::columns(chunk, &DrawnStates::new(chunk.data()), biome_map, dimension)
    }
    /// The all-cached path must return exactly the per-cell reductions the
    /// old override produced, including negative chunk coordinates.
    #[test]
    fn cached_grid_equals_each_cells_reduction() {
        let mut cache: FxHashMap<(i32, i32), PackedColumns> = FxHashMap::default();
        let columns: Arc<[Column; 256]> = Arc::new(std::array::from_fn(|i| {
            Column::from_surface(Some(Surface {
                height: 60 + i as i32 % 8,
                state: BlockStateId(i as u32 % 3 + 1),
                water: None,
                biome: 0,
            }))
        }));
        cache.insert((0, 0), PackedColumns::new(&columns));
        cache.insert((-1, -1), PackedColumns::new(&columns));
        for (x, z) in [(0, 0), (4, 4), (8, 8), (-8, -8), (-16, -16)] {
            let fast = cached_grid(&cache, x, z, 4, 2)
                .unwrap_or_else(|| panic!("inside cached chunks at {x},{z}"));
            for dz in 0..2 {
                for dx in 0..2 {
                    let (wx, wz) = (x + dx * 4, z + dz * 4);
                    assert_eq!(
                        fast[dz as usize * 2 + dx as usize],
                        Column::reduced(&columns, (wx & 15) as usize, (wz & 15) as usize, 4)
                    );
                }
            }
        }
        // One missing chunk falls back to the generator path.
        assert!(cached_grid(&cache, 12, 0, 4, 2).is_none());
        assert!(cached_grid(&cache, 0, 0, 32, 2).is_none());
    }

    use super::*;
    /// Superflat far columns, with the structure pipeline running (the classic flat preset with
    /// structures on): no trees with `features` off, the biome's trees with it on.
    #[test]
    #[ignore = "daily"]
    fn a_superflat_lod_column_draws_flat_ground_without_trees() -> crate::Result<()> {
        let root = std::path::PathBuf::from(
            std::env::var_os("HORIZON_TEST_RESOURCES").expect("resources"),
        );
        let assets = crate::assets::Assets::load(&root)?;
        let biomes = crate::biome::Biomes::load(
            &horizon_assets::resource_source::ResourceRoot::directory(root.to_path_buf()),
        )?;
        let item_data = crate::test_resources::item_data(
            &root,
            horizon_world::native_load_context::DataLoadOrigin::ServerDataLoad,
        )?;
        let resources = crate::vanillagen::TerrainResources {
            data: None,
            dir: &root.join("worldgen"),
            registry: &assets.registry,
            biomes: &biomes,
            item_data: &item_data,
        };
        let mut flat = horizon_world::worldgen::generator::FlatSettings {
            structure_candidates: None,
            layers: vec![
                ("minecraft:bedrock".into(), 1),
                ("minecraft:dirt".into(), 2),
                ("minecraft:grass_block".into(), 1),
            ],
            biome: "minecraft:plains".into(),
            structure_overrides: Some(vec![
                "minecraft:strongholds".into(),
                "minecraft:villages".into(),
            ]),
            features: false,
            lakes: false,
        };
        let columns = |flat: &horizon_world::worldgen::generator::FlatSettings| {
            let terrain = VanillaTerrain::for_flat(
                resources,
                &Default::default(),
                1234,
                flat,
                true,
                &"minecraft:overworld".into(),
            )?;
            crate::Result::Ok(VanillaLodSampler::new(Arc::new(terrain)).grid(-32, -32, 1, 64))
        };
        for column in columns(&flat)? {
            for span in &column.spans {
                let name = assets.registry.state(span.state).unwrap().name.as_str();
                assert!(
                    !name.ends_with("_leaves") && !name.ends_with("_log"),
                    "superflat LOD drew {name}"
                );
            }
            let surface = column
                .surface
                .map(|s| assets.registry.state(s.state).unwrap().name.as_str());
            assert_eq!(surface, Some("minecraft:grass_block"));
        }
        flat.biome = "minecraft:forest".into();
        flat.features = true;
        assert!(columns(&flat)?.iter().any(|column| {
            column.spans.iter().any(|span| {
                let name = assets.registry.state(span.state).unwrap().name.as_str();
                name.ends_with("_log") || name.ends_with("_leaves")
            })
        }));
        Ok(())
    }
    /// What waits for the decoration threads shrinks with the memory left, and what is kept is
    /// what is nearest the player.
    #[test]
    fn far_detail_asked_for_in_short_memory_keeps_the_nearest() {
        let mut requests = Requests::default();
        let chunks: Vec<_> = (0..40).map(|x| (x, 0)).collect();
        requests.ask_up_to(&chunks, [16 * 20, 0], 5);
        let mut kept: Vec<_> = requests.chunks.iter().copied().collect();
        kept.sort_unstable();
        // Centres are at 16 x + 8, the player at 320: chunks 19 and 20 are 8 blocks away, 18 and 21
        // 24, and 17 and 22 both 40, of which the lower key goes first.
        assert_eq!(kept, [(17, 0), (18, 0), (19, 0), (20, 0), (21, 0)]);
        requests.ask_up_to(&chunks, [0, 0], usize::MAX);
        assert_eq!(requests.chunks.len(), 40);
    }
    /// The far decoration threads build what the latest request asks for:
    /// the columns an earlier one asked for, left behind since, are not built.
    #[test]
    fn far_detail_follows_the_latest_request() {
        let mut requests = Requests::default();
        requests.ask(&[(0, 0), (1, 0), (40, 0)], [0, 0]);
        // Flown on east: the columns at the start are behind, out of the request.
        requests.current.insert(batch_origin((48, 0)));
        requests.finished.insert((41, 0));
        requests.ask(&[(40, 0), (41, 0), (48, 1), (60, 3)], [640, 0]);
        let mut pending: Vec<_> = requests.chunks.iter().copied().collect();
        pending.sort_unstable();
        // Neither what is being built nor what is done is asked for again.
        assert_eq!(pending, [(40, 0), (60, 3)]);
        assert_eq!(requests.center, [640, 0]);
    }
    /// The threads build the nearest batch first, unless one a little farther finds more of its
    /// protos ready.
    #[test]
    fn far_batches_beside_built_ones_go_first() {
        let mut requests = Requests::default();
        assert_eq!(requests.next(|_| 0), None);
        requests.ask(&[(0, 0), (8, 0), (15, 7), (40, 0)], [0, 0]);
        assert_eq!(requests.next(|_| 0), Some((0, 0)));
        assert_eq!(requests.next(|origin| origin.0 as usize), Some((8, 0)));
    }
    /// The far tiles the decoration threads build while they share one level's generator
    /// (`FarLevel`: samplers, tables and caches once, structure starts per thread) are those
    /// a generator built for the batch alone makes, for fixed seeds and positions.
    #[test]
    #[ignore = "daily"]
    fn far_tiles_from_threads_sharing_one_level_equal_those_of_separate_generators()
    -> crate::Result<()> {
        let root = std::path::PathBuf::from(
            std::env::var_os("HORIZON_TEST_RESOURCES").expect("resources"),
        );
        let assets = crate::assets::Assets::load(&root)?;
        let biomes = crate::biome::Biomes::load(
            &horizon_assets::resource_source::ResourceRoot::directory(root.to_path_buf()),
        )?;
        let item_data = crate::test_resources::item_data(&root, DataLoadOrigin::ServerDataLoad)?;
        let resources = crate::vanillagen::TerrainResources {
            data: None,
            dir: &root.join("worldgen"),
            registry: &assets.registry,
            biomes: &biomes,
            item_data: &item_data,
        };
        // Batch origins, in chunks: spawn's, its neighbours' (overlapping halos) and far ones.
        let origins = [(0, 0), (8, 0), (0, 8), (-24, 16), (40, -32), (104, 72)];
        for seed in [1234, 4321] {
            let terrain = Arc::new(VanillaTerrain::new(resources, seed)?);
            let mut reference: FxHashMap<(i32, i32), Arc<[Column; 256]>> = FxHashMap::default();
            for origin in origins {
                // As each thread built its own generator before: fresh, for this batch alone.
                let generator = super::far_generator(&terrain).expect("far generator");
                let mut worker = generator.worker();
                let shaper = generator.chunk_shaper().map(|s| &**s);
                decorated_batch(
                    &mut worker,
                    &terrain.alias(),
                    origin,
                    BATCH,
                    shaper,
                    None,
                    &AtomicBool::new(false),
                    |chunk| {
                        let pos = chunk.position();
                        reference.insert(
                            (pos.x, pos.z),
                            columns(chunk, &terrain.biome_map, &terrain.dimension),
                        );
                    },
                )?;
            }
            assert_eq!(reference.len(), origins.len() * (BATCH * BATCH) as usize);
            // One thread's batches, which share their halos. How many chunks are kept depends on
            // the machine's free memory; the columns must not.
            let generator = super::far_generator(&terrain).expect("far generator");
            let mut worker = generator.worker();
            let shaper = generator.chunk_shaper().map(|s| &**s);
            let protos = Mutex::new(Protos::default());
            for origin in origins {
                decorated_batch(
                    &mut worker,
                    &terrain.alias(),
                    origin,
                    BATCH,
                    shaper,
                    Some(&protos),
                    &AtomicBool::new(false),
                    |chunk| {
                        let pos = chunk.position();
                        let columns = columns(chunk, &terrain.biome_map, &terrain.dimension);
                        assert!(
                            columns == reference[&(pos.x, pos.z)],
                            "seed {seed}: {pos:?} differs with chunks other batches generated"
                        );
                    },
                )?;
            }
            // The real threads, normal priority so a loaded machine does not starve them.
            let builder = Builder::new(terrain.clone(), false);
            let wanted: Vec<_> = reference.keys().copied().collect();
            builder.request(&wanted, [0, 0]);
            let mut built: FxHashMap<(i32, i32), Arc<[Column; 256]>> = FxHashMap::default();
            let started = std::time::Instant::now();
            while built.len() < wanted.len() {
                assert!(
                    started.elapsed() < std::time::Duration::from_secs(900),
                    "far decoration built {} of {} chunks",
                    built.len(),
                    wanted.len()
                );
                if let Ok((key, columns)) = builder
                    .results
                    .recv_timeout(std::time::Duration::from_millis(500))
                {
                    built.insert(key, columns);
                } else {
                    // Critical memory pressure drops requests: ask again.
                    builder.request(&wanted, [0, 0]);
                }
            }
            for (key, columns) in &built {
                if let Some(expected) = reference.get(key) {
                    assert!(
                        columns == expected,
                        "seed {seed}: far tile {key:?} differs from a generator of its own"
                    );
                }
            }
        }
        Ok(())
    }
    /// The far tile of a world with a stem of its own and structures off is the one its own
    /// generator makes, not the one of the preset the world is named after.
    #[test]
    #[ignore = "daily"]
    fn far_tiles_are_those_of_the_worlds_own_stem() -> crate::Result<()> {
        let root = std::path::PathBuf::from(
            std::env::var_os("HORIZON_TEST_RESOURCES").expect("resources"),
        );
        let assets = crate::assets::Assets::load(&root)?;
        let biomes = crate::biome::Biomes::load(
            &horizon_assets::resource_source::ResourceRoot::directory(root.to_path_buf()),
        )?;
        let item_data = crate::test_resources::item_data(&root, DataLoadOrigin::ServerDataLoad)?;
        let resources = crate::vanillagen::TerrainResources {
            data: None,
            dir: &root.join("worldgen"),
            registry: &assets.registry,
            biomes: &biomes,
            item_data: &item_data,
        };
        let stem = serde_json::json!({
            "type": "minecraft:overworld",
            "generator": {
                "type": "minecraft:noise",
                "settings": "minecraft:amplified",
                "biome_source": {"type": "minecraft:fixed", "biome": "minecraft:desert"},
            },
        });
        let terrain = VanillaTerrain::for_world_with_settings(
            resources,
            &Default::default(),
            1234,
            "minecraft:normal",
            "minecraft:overworld",
            false,
            Some(&stem),
            None,
        )?;
        let far = super::far_generator(&terrain)?;
        let tile = |generator: &OverworldGenerator| -> crate::Result<_> {
            let mut worker = generator.worker();
            let chunk = decorated_region(&mut worker, (0, 0), &AtomicBool::new(false))?.unwrap();
            Ok(columns(&chunk, &terrain.biome_map, &terrain.dimension))
        };
        assert!(tile(&far)? == tile(&terrain.generator)?);
        // With structures, a desert starts one well within 32 chunks.
        let mut worker = far.worker();
        assert!((0..32 * 32).all(|i| {
            let chunk = horizon_core::position::ChunkPos::new(i % 32, i / 32);
            worker.structure_starts(chunk).is_empty()
        }));
        Ok(())
    }
    /// Snowy mountains beside a river, and frozen peaks: the preview and the generated
    /// columns that replace it both have snow, nearly everywhere the same.
    #[test]
    #[ignore = "daily"]
    fn far_previews_and_generated_columns_have_the_same_snow() -> crate::Result<()> {
        let root = std::path::PathBuf::from(
            std::env::var_os("HORIZON_TEST_RESOURCES").expect("resources"),
        );
        let assets = crate::assets::Assets::load(&root)?;
        let biomes = crate::biome::Biomes::load(
            &horizon_assets::resource_source::ResourceRoot::directory(root.to_path_buf()),
        )?;
        let item_data = crate::test_resources::item_data(&root, DataLoadOrigin::ServerDataLoad)?;
        let resources = crate::vanillagen::TerrainResources {
            data: None,
            dir: &root.join("worldgen"),
            registry: &assets.registry,
            biomes: &biomes,
            item_data: &item_data,
        };
        let terrain = Arc::new(VanillaTerrain::new(resources, 777)?);
        let mut sampler = VanillaLodSampler::new(terrain.clone());
        let mut worker = terrain.generator.worker();
        let snowy = |column: &Column| {
            let top = column.spans.last().expect("ground");
            top.light & crate::lod::SNOW_ON_TOP != 0
        };
        let (mut layers, mut previewed, mut same) = (0, 0, 0);
        for (x, z) in [(12, 85), (12, 90), (16, 95), (4, 90), (149, -167)] {
            let chunk = decorated_region(&mut worker, (x, z), &AtomicBool::new(false))?.unwrap();
            let real = columns(&chunk, &terrain.biome_map, &terrain.dimension);
            let preview = sampler.grid(x * 16, z * 16, 1, 16);
            for (index, (real, preview)) in real.iter().zip(&preview).enumerate() {
                let top = i32::from(real.spans.last().unwrap().max);
                let over = chunk.block((index & 15) as i32, top, (index >> 4) as i32);
                let layer = assets.registry.state(over).unwrap().name == "minecraft:snow";
                assert_eq!(snowy(real), layer, "chunk {x} {z} column {index}");
                layers += usize::from(layer);
                previewed += usize::from(snowy(preview));
                same += usize::from(snowy(preview) == layer);
            }
        }
        assert!(layers > 512, "{layers} of 1280 columns have a snow layer");
        assert!(
            same > 1156,
            "{same} of 1280 alike: {layers} with snow, {previewed} previewed"
        );
        Ok(())
    }
    #[test]
    #[ignore = "daily"]
    fn decorated_lod_refines_real_seed_canopies_and_all_dimensions() -> crate::Result<()> {
        let root = std::path::PathBuf::from(
            std::env::var_os("HORIZON_TEST_RESOURCES").expect("resources"),
        );
        let assets = crate::assets::Assets::load(&root)?;
        let biomes = crate::biome::Biomes::load(
            &horizon_assets::resource_source::ResourceRoot::directory(root.to_path_buf()),
        )?;
        let item_data = crate::test_resources::item_data(&root, DataLoadOrigin::ServerDataLoad)?;
        let terrain_resources = crate::vanillagen::TerrainResources {
            data: None,
            dir: &root.join("worldgen"),
            registry: &assets.registry,
            biomes: &biomes,
            item_data: &item_data,
        };
        let terrain = Arc::new(VanillaTerrain::new(terrain_resources, 1234)?);
        let mut sampler = VanillaLodSampler::new(terrain.clone());
        // This bounded test waits for decoration. Idle workers can be starved
        // by other tests, so keep the real request/result path at normal priority.
        sampler.builder = Some(Builder::new(terrain.clone(), false));
        let mut fork = sampler.fork().expect("independent far sampler");
        let direct = sampler.grid(-1024, 0, 32, 16);
        assert_eq!(
            direct,
            fork.grid(-1024, 0, 32, 16),
            "sampling workers must agree on seed/biome vegetation"
        );
        let grass = assets
            .registry
            .default_state("minecraft:grass_block")
            .unwrap();
        let planted = |ground, biome, width, x, z| {
            let mut column = Column::from_surface(Some(Surface {
                height: 80,
                state: ground,
                water: None,
                biome,
            }));
            sampler.vegetation.apply(&mut column, x, z, width, 240);
            column
        };
        let forest = biomes.id("minecraft:forest");
        let plains = biomes.id("minecraft:plains");
        let leaves = |column: &Column| {
            column.spans.iter().any(|span| {
                assets
                    .registry
                    .state(span.state)
                    .unwrap()
                    .name
                    .ends_with("_leaves")
            })
        };
        let mut forest_count = 0;
        let mut plains_count = 0;
        for z in 0..64 {
            for x in 0..64 {
                forest_count += usize::from(leaves(&planted(grass, forest, 1, x, z)));
                plains_count += usize::from(leaves(&planted(grass, plains, 1, x, z)));
            }
        }
        assert!(
            forest_count > 1000 && forest_count > plains_count * 4,
            "feature-derived vegetation density: forest={forest_count}, plains={plains_count}"
        );
        for width in [16, 32, 128, 512, 1024] {
            assert!(
                leaves(&planted(grass, forest, width, 0, 0)),
                "forest canopy missing at scale {width}"
            );
        }
        // The End's chorus plants come from the biome's own feature data: only
        // end highlands carry it, and only end stone is a valid ground.
        let end_stone = assets
            .registry
            .default_state("minecraft:end_stone")
            .unwrap();
        let chorus_name = |state| {
            matches!(
                assets.registry.state(state).unwrap().name.as_str(),
                "minecraft:chorus_plant" | "minecraft:chorus_flower"
            )
        };
        let chorus = |column: &Column| column.spans.iter().any(|span| chorus_name(span.state));
        let highlands = biomes.id("minecraft:end_highlands");
        assert!(
            sampler.vegetation.chorus_count(highlands).unwrap_or(0.) > 0.,
            "end highlands keep the chorus feature"
        );
        assert_eq!(
            sampler.vegetation.chorus_count(forest),
            None,
            "a biome without the feature estimates none"
        );
        let mut highlands_count = 0;
        let mut control_count = 0;
        for z in 0..64 {
            for x in 0..64 {
                highlands_count += usize::from(chorus(&planted(end_stone, highlands, 1, x, z)));
                control_count += usize::from(chorus(&planted(end_stone, forest, 1, x, z)));
            }
        }
        assert!(
            highlands_count > 0 && control_count == 0,
            "feature-derived chorus density: highlands={highlands_count}, forest={control_count}"
        );
        let stem = (0..64)
            .flat_map(|z| (0..64).map(move |x| (x, z)))
            .map(|(x, z)| planted(end_stone, highlands, 1, x, z))
            .find(|column| chorus(column))
            .expect("a chorus column");
        let plant = stem
            .spans
            .iter()
            .find(|span| chorus_name(span.state))
            .unwrap();
        assert!(
            (2..=5).contains(&(i32::from(plant.max - plant.min))),
            "stem height follows the feature's 2..=5"
        );
        let top = stem.spans.last().unwrap();
        assert_eq!(
            assets.registry.state(top.state).unwrap().name,
            "minecraft:chorus_flower"
        );
        assert_eq!(stem.surface.unwrap().height, i32::from(top.max));
        let mut wide = 0;
        for width in [2, 4] {
            for z in (0..64).step_by(2) {
                for x in (0..64).step_by(2) {
                    wide += usize::from(chorus(&planted(end_stone, highlands, width, x, z)));
                }
            }
        }
        assert!(wide > 0, "nearby LOD cells still draw chorus");
        for z in (0..64).step_by(16) {
            for x in (0..64).step_by(16) {
                assert!(
                    !chorus(&planted(end_stone, highlands, 16, x, z)),
                    "a 16-block cell is too wide to read as one plant"
                );
            }
        }
        let key = (-64, 0);
        sampler.request_detail(&[key], [-1024, 0]);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        let generated = loop {
            if let Some((_, columns)) = sampler.drain_details().into_iter().find(|(k, _)| *k == key)
            {
                break columns;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "decoration worker stalled"
            );
            std::thread::sleep(std::time::Duration::from_millis(5));
        };
        let count = |suffix: &str| {
            generated
                .iter()
                .flat_map(|column| &column.spans)
                .filter(|span| {
                    assets
                        .registry
                        .state(span.state)
                        .unwrap()
                        .name
                        .ends_with(suffix)
                })
                .map(|span| i32::from(span.max - span.min))
                .sum::<i32>()
        };
        assert!(count("_leaves") > 0, "unexplored forest has a real canopy");
        assert!(count("_log") > 0, "canopy retains its trunks");
        let sky = |span: &Span| (span.light >> 4) & 15;
        assert!(
            generated
                .iter()
                .filter_map(|column| column.spans.last())
                .all(|top| sky(top) == 15),
            "the top of every column is in the open"
        );
        assert!(
            generated
                .iter()
                .flat_map(|column| &column.spans)
                .any(|span| (1..15).contains(&sky(span))),
            "ground under the canopy is shaded, not black"
        );
        assert!(generated.iter().all(|column| {
            column
                .spans
                .windows(2)
                .all(|pair| pair[0].max <= pair[1].min)
        }));
        for z in 0..16 {
            for x in 0..16 {
                assert_eq!(
                    sampler.column(key.0 * 16 + x, key.1 * 16 + z),
                    generated[(z * 16 + x) as usize]
                );
            }
        }
        sampler.request_detail(&[key], [-1024, 0]);
        let cached = sampler.drain_details();
        assert!(cached[0].1 == generated, "the chunk kept, as it was made");
        drop(sampler);
        let mut worker = terrain.generator.worker();
        let started = std::time::Instant::now();
        for x in 0..BATCH {
            for z in 0..BATCH {
                decorated_region(&mut worker, (key.0 + x, key.1 + z), &AtomicBool::new(false))?
                    .unwrap();
            }
        }
        let separate = started.elapsed();
        let started = std::time::Instant::now();
        let mut emitted = FxHashMap::default();
        let region = decorated_batch(
            &mut worker,
            &Default::default(),
            key,
            BATCH,
            None,
            None,
            &AtomicBool::new(false),
            |chunk| {
                let pos = chunk.position();
                assert!(
                    emitted
                        .insert(
                            (pos.x, pos.z),
                            columns(chunk, &terrain.biome_map, "minecraft:overworld")
                        )
                        .is_none()
                );
            },
        )?;
        eprintln!(
            "far generation: {} separate targets={separate:?}, shared targets={:?}",
            emitted.len(),
            started.elapsed()
        );
        assert_eq!(emitted.len(), (BATCH * BATCH) as usize);
        for (key, data) in emitted {
            assert_eq!(
                data,
                columns(&region[&key], &terrain.biome_map, "minecraft:overworld"),
                "emitted before all neighbouring features completed"
            );
        }
        assert_eq!(batch_origin((-1, -BATCH - 1)), (-BATCH, -2 * BATCH));
        let stop = AtomicBool::new(true);
        assert!(decorated_region(&mut terrain.generator.worker(), key, &stop)?.is_none());
        for (dimension, center) in [
            ("minecraft:the_nether", (0, 0)),
            ("minecraft:the_end", (16, 0)),
        ] {
            let generator = OverworldGenerator::for_dimension(
                terrain.generator.data().clone(),
                1234,
                "minecraft:normal",
                dimension,
            )?;
            let mut emitted = 0;
            let mut region = decorated_batch(
                &mut generator.worker(),
                &Default::default(),
                center,
                BATCH,
                None,
                None,
                &AtomicBool::new(false),
                |_| emitted += 1,
            )?;
            assert_eq!(emitted, (BATCH * BATCH) as usize);
            let chunk = region.remove(&center).unwrap();
            let data = columns(&chunk, &terrain.biome_map, dimension);
            if dimension == "minecraft:the_nether" {
                assert!(
                    data.iter()
                        .flat_map(|c| &c.spans)
                        .all(|s| s.light & 0xf0 == 0)
                );
                assert!(data.iter().flat_map(|c| &c.spans).any(|s| {
                    assets.registry.state(s.state).unwrap().name == "minecraft:lava"
                        && s.light >> 12 == 15
                }));
            } else {
                assert!(
                    data.iter().all(|c| c.spans.is_empty()),
                    "End void stays empty"
                );
            }
        }
        // A level's chunk shaper goes over far decoration's chunks as over the real ones: one that
        // empties the target leaves nothing to draw there, trees and ores included.
        #[derive(Debug)]
        struct Empty((i32, i32));
        impl horizon_core::chunk_shape::ChunkShaper for Empty {
            fn shape(
                &self,
                cx: i32,
                cz: i32,
                fill: &mut dyn FnMut(horizon_core::chunk_shape::ShapedRun<'_>),
            ) {
                if (cx, cz) != self.0 {
                    return;
                }
                for i in 0..256 {
                    fill(horizon_core::chunk_shape::ShapedRun {
                        x: cx * 16 + i % 16,
                        z: cz * 16 + i / 16,
                        y: -64,
                        height: 448,
                        block: "minecraft:air",
                    });
                }
            }
            fn keeps_piece(&self, _: [i32; 3], _: [i32; 3]) -> bool {
                true
            }
        }
        let mut shaped = None;
        decorated_batch(
            &mut terrain.generator.worker(),
            &Default::default(),
            key,
            BATCH,
            Some(&Empty(key)),
            None,
            &AtomicBool::new(false),
            |chunk| {
                let pos = chunk.position();
                if (pos.x, pos.z) == key {
                    shaped = Some(columns(chunk, &terrain.biome_map, "minecraft:overworld"));
                }
            },
        )?;
        assert!(
            shaped
                .expect("target emitted")
                .iter()
                .all(|c| c.spans.is_empty()),
            "an emptied chunk draws nothing far away"
        );
        // Reuse the saved-proto bastion fixture. Repeated speculative regions
        // must reconstruct structures after their one-shot placement flags ran.
        let generator = OverworldGenerator::for_dimension(
            terrain.generator.data().clone(),
            -1860902098141295193,
            "minecraft:normal",
            "minecraft:the_nether",
        )?;
        let mut worker = generator.worker();
        let mut previous = None;
        for _ in 0..2 {
            let chunk = decorated_region(&mut worker, (3, 7), &AtomicBool::new(false))?.unwrap();
            assert!(
                chunk
                    .structures()
                    .iter()
                    .any(|(name, _, _, _)| name.contains("bastion"))
            );
            let data = columns(&chunk, &terrain.biome_map, "minecraft:the_nether");
            let snapshot = (data, chunk.block_entities);
            if let Some(previous) = &previous {
                assert_eq!(
                    &snapshot, previous,
                    "speculative structure state leaked between regions"
                );
            }
            previous = Some(snapshot);
        }
        Ok(())
    }
    /// Small End islands are decoration over the void, so the direct sampler
    /// has to estimate them from `end_island_decorated`.
    #[test]
    #[ignore = "daily"]
    fn end_small_islands_are_estimated_over_the_void() -> crate::Result<()> {
        let root = std::path::PathBuf::from(
            std::env::var_os("HORIZON_TEST_RESOURCES").expect("resources"),
        );
        let assets = crate::assets::Assets::load(&root)?;
        let biomes = crate::biome::Biomes::load(
            &horizon_assets::resource_source::ResourceRoot::directory(root.to_path_buf()),
        )?;
        let item_data = crate::test_resources::item_data(&root, DataLoadOrigin::ServerDataLoad)?;
        let terrain_resources = crate::vanillagen::TerrainResources {
            data: None,
            dir: &root.join("worldgen"),
            registry: &assets.registry,
            biomes: &biomes,
            item_data: &item_data,
        };
        let terrain = Arc::new(VanillaTerrain::for_dimension(
            terrain_resources,
            1234,
            "minecraft:the_end",
        )?);
        let mut sampler = VanillaLodSampler::new(terrain.clone());
        let mut search = terrain.generator.worker();
        let mut center = None;
        'search: for x in (1024..=8192).step_by(512) {
            for z in (-8192..=8192).step_by(512) {
                let biome = search.noise_biomes(&[[x >> 2, 16, z >> 2]]);
                if biome.first().and_then(|name| name.as_deref())
                    != Some("minecraft:small_end_islands")
                {
                    continue;
                }
                if search.surface_sample(x, z).is_some() {
                    continue;
                }
                center = Some((x, z));
                break 'search;
            }
        }
        let (cx, cz) = center.expect("a small end islands region");
        let end_stone = assets
            .registry
            .default_state("minecraft:end_stone")
            .unwrap();
        // The estimator itself, a wide void at one block per cell.
        let mut islands = 0;
        for z in cz - 128..cz + 128 {
            for x in cx - 128..cx + 128 {
                let mut column = Column::default();
                sampler.islands.apply(&mut column, x, z, 1, 240);
                let Some(surface) = column.surface else {
                    continue;
                };
                assert!(
                    (56..=71).contains(&surface.height),
                    "island top at {}",
                    surface.height
                );
                assert_eq!(surface.state, end_stone);
                assert!(column.spans.iter().any(|span| {
                    span.state == end_stone && i32::from(span.max) == surface.height
                }));
                assert!(
                    column.spans.iter().all(|span| i32::from(span.min) >= 45),
                    "an estimated island floats above the void"
                );
                islands += 1;
            }
        }
        assert!(islands > 0, "no estimated small islands in a 256² void");
        // And through the whole direct-sampling path with the real biome map.
        let sampled = sampler.grid(cx - 32, cz - 32, 1, 64);
        assert!(
            sampled.iter().any(|column| column
                .surface
                .is_some_and(|surface| surface.state == end_stone)),
            "direct sampling shows an island in the real small end islands biome"
        );
        Ok(())
    }
    /// The refined path must keep the real feature's end stone in its columns.
    #[test]
    #[ignore = "daily"]
    fn end_small_islands_from_decoration_survive_far_columns() -> crate::Result<()> {
        let root = std::path::PathBuf::from(
            std::env::var_os("HORIZON_TEST_RESOURCES").expect("resources"),
        );
        let assets = crate::assets::Assets::load(&root)?;
        let biomes = crate::biome::Biomes::load(
            &horizon_assets::resource_source::ResourceRoot::directory(root.to_path_buf()),
        )?;
        let item_data = crate::test_resources::item_data(&root, DataLoadOrigin::ServerDataLoad)?;
        let terrain_resources = crate::vanillagen::TerrainResources {
            data: None,
            dir: &root.join("worldgen"),
            registry: &assets.registry,
            biomes: &biomes,
            item_data: &item_data,
        };
        let terrain = Arc::new(VanillaTerrain::for_dimension(
            terrain_resources,
            1234,
            "minecraft:the_end",
        )?);
        let sampler = VanillaLodSampler::new(terrain.clone());
        let mut worker = terrain.generator.worker();
        let stop = AtomicBool::new(false);
        let mut centers = Vec::new();
        'search: for cx in (64..=512).step_by(4) {
            for cz in (-512..=512).step_by(4) {
                let (x, z) = (cx * 16 + 8, cz * 16 + 8);
                let biome = worker.noise_biomes(&[[x >> 2, 16, z >> 2]]);
                if biome.first().and_then(|name| name.as_deref())
                    != Some("minecraft:small_end_islands")
                {
                    continue;
                }
                if worker.surface_sample(x, z).is_some() {
                    continue;
                }
                centers.push((cx, cz));
                if centers.len() >= 200 {
                    break 'search;
                }
            }
        }
        for &(cx, cz) in &centers {
            // The replay is cheap; only decorate chunks it actually places in.
            let origins = sampler.islands.origins(cx, cz);
            if origins.is_empty() {
                continue;
            }
            let Some(chunk) = decorated_region(&mut worker, (cx, cz), &stop)? else {
                continue;
            };
            for [x, y, z] in &origins {
                assert!((55..=70).contains(y), "island origin at y {y} in {cx} {cz}");
                assert_eq!(
                    chunk.block_name(*x, *y, *z),
                    "minecraft:end_stone",
                    "exact origin {x} {y} {z} is the real island's top centre"
                );
            }
            let min = chunk.terrain.min_y();
            let max = min + chunk.terrain.height();
            let mut raw = 0;
            for y in min..max {
                for z in 0..16 {
                    for x in 0..16 {
                        raw += usize::from(chunk.block_name(x, y, z) == "minecraft:end_stone");
                    }
                }
            }
            let kept: usize = columns(&chunk, &terrain.biome_map, "minecraft:the_end")
                .iter()
                .flat_map(|column| &column.spans)
                .filter(|span| {
                    assets.registry.state(span.state).unwrap().name == "minecraft:end_stone"
                })
                .map(|span| (span.max - span.min) as usize)
                .sum();
            assert_eq!(
                raw, kept,
                "far columns keep the real small island in {cx} {cz}"
            );
            return Ok(());
        }
        panic!(
            "no exact small end island among {} candidates",
            centers.len()
        );
    }
    /// Vanilla decoration places chorus plants in the End; the far columns must
    /// keep them even though they are not motion-blocking blocks.
    #[test]
    #[ignore = "daily"]
    fn end_far_columns_keep_real_chorus_plants() -> crate::Result<()> {
        let root = std::path::PathBuf::from(
            std::env::var_os("HORIZON_TEST_RESOURCES").expect("resources"),
        );
        let assets = crate::assets::Assets::load(&root)?;
        let biomes = crate::biome::Biomes::load(
            &horizon_assets::resource_source::ResourceRoot::directory(root.to_path_buf()),
        )?;
        let item_data = crate::test_resources::item_data(&root, DataLoadOrigin::ServerDataLoad)?;
        let terrain_resources = crate::vanillagen::TerrainResources {
            data: None,
            dir: &root.join("worldgen"),
            registry: &assets.registry,
            biomes: &biomes,
            item_data: &item_data,
        };
        let terrain = Arc::new(VanillaTerrain::for_dimension(
            terrain_resources,
            1234,
            "minecraft:the_end",
        )?);
        let mut worker = terrain.generator.worker();
        let chorus = |state| {
            matches!(
                assets.registry.state(state).unwrap().name.as_str(),
                "minecraft:chorus_plant" | "minecraft:chorus_flower"
            )
        };
        let mut checked = 0;
        'search: for cx in (-160..=160).step_by(16) {
            for cz in (-160..=160).step_by(16) {
                let (x, z) = (cx * 16 + 8, cz * 16 + 8);
                let biome = worker.noise_biomes(&[[x >> 2, 16, z >> 2]]);
                if biome.first().and_then(|name| name.as_deref()) != Some("minecraft:end_highlands")
                {
                    continue;
                }
                if worker.surface_sample(x, z).is_none() {
                    continue;
                }
                checked += 1;
                if checked > 24 {
                    break 'search;
                }
                let Some(chunk) = decorated_region(&mut worker, (cx, cz), &AtomicBool::new(false))?
                else {
                    continue;
                };
                let min = chunk.terrain.min_y();
                let max = min + chunk.terrain.height();
                let mut raw = 0;
                for y in min..max {
                    for zz in 0..16 {
                        for xx in 0..16 {
                            raw += usize::from(chorus(chunk.block(xx, y, zz)));
                        }
                    }
                }
                if raw == 0 {
                    continue;
                }
                let kept: usize = columns(&chunk, &terrain.biome_map, "minecraft:the_end")
                    .iter()
                    .flat_map(|column| &column.spans)
                    .filter(|span| chorus(span.state))
                    .map(|span| (span.max - span.min) as usize)
                    .sum();
                assert_eq!(
                    raw, kept,
                    "far columns keep every real chorus block in {cx} {cz}"
                );
                return Ok(());
            }
        }
        panic!("no generated end_highlands chunk with chorus among {checked} candidates");
    }
}
