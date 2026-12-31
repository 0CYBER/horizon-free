/// Chunk generation resolves just the searches that can affect a start.
/// A full lookup distributes the remaining searches among its callers.
/// Both paths share one result per search, in the original ring order.
struct RingWork {
    /// The biome source is a `FixedBiomeSource`, which has its own horizontal search.
    fixed: bool,
    /// The concentric-ring sets, some with no positions.
    sets: Vec<usize>,
    /// Set index and search, sets in `possible_sets` order.
    searches: Vec<(usize, RingSearch)>,
    next: AtomicUsize,
    found: Vec<OnceLock<ChunkPos>>,
    /// A terrain provider can supply different biome sources to different chunks.
    provider: Mutex<()>,
}
impl RingWork {
    fn new(sets: Vec<(usize, Vec<RingSearch>)>) -> Self {
        let indices = sets.iter().map(|(set, _)| *set).collect();
        let searches: Vec<(usize, RingSearch)> = sets
            .into_iter()
            .flat_map(|(set, searches)| searches.into_iter().map(move |s| (set, s)))
            .collect();
        Self {
            fixed: false,
            sets: indices,
            next: AtomicUsize::new(0),
            found: (0..searches.len()).map(|_| OnceLock::new()).collect(),
            provider: Mutex::new(()),
            searches,
        }
    }
    fn resolve(
        &self,
        index: usize,
        preferred: &BTreeSet<BiomeId>,
        biomes: &mut dyn FnMut(&[[i32; 3]]) -> Vec<BiomeId>,
    ) -> ChunkPos {
        *self.found[index].get_or_init(|| {
            let search = &self.searches[index].1;
            if self.fixed {
                search.find_fixed(preferred, biomes)
            } else {
                search.find(preferred, biomes)
            }
        })
    }

    /// Without ring exclusions, only this exact start chunk matters.
    /// A later full lookup can reuse each result, never the partial map.
    fn nearby<'a>(
        &self,
        chunk: ChunkPos,
        name: impl Fn(usize) -> String,
        preferred: impl Fn(usize) -> &'a BTreeSet<BiomeId>,
        biomes: &mut dyn FnMut(&[[i32; 3]]) -> Vec<BiomeId>,
    ) -> Rings {
        let mut rings = Rings::new();
        for (index, (set, search)) in self.searches.iter().enumerate() {
            if !search.may_land_near(chunk.x, chunk.z, 0) {
                continue;
            }
            let pos = self.resolve(index, preferred(*set), biomes);
            if pos == chunk {
                rings.entry(name(*set)).or_default().push(pos);
            }
        }
        rings
    }

    /// The nearest to block `at` (x, z) of the chunks `ask` takes, the first in vanilla's order
    /// when several are as near. `ask` gets a search of `set` and which chunks would be nearer
    /// than the best so far; it is asked by the least distance the searches can end at, until no
    /// other can be as near.
    fn nearest<T>(
        &self,
        set: usize,
        at: [i32; 2],
        ask: &mut dyn FnMut(usize, &dyn Fn(ChunkPos) -> bool) -> Option<(ChunkPos, T)>,
    ) -> Option<(ChunkPos, T)> {
        let mut order: Vec<(i128, usize)> = (self.searches.iter().enumerate())
            .filter(|(_, (of, _))| *of == set)
            .map(|(index, (_, search))| (search.least_distance(at[0], at[1]), index))
            .collect();
        order.sort_unstable();
        let mut best: Option<((i128, usize), ChunkPos, T)> = None;
        for (least, index) in order {
            let so_far = best.as_ref().map(|(place, ..)| *place);
            if so_far.is_some_and(|(distance, _)| least > distance) {
                break;
            }
            let place = |chunk| (ring_distance(chunk, at[0], at[1]), index);
            let nearer = |chunk| so_far.is_none_or(|so_far| place(chunk) < so_far);
            if let Some((chunk, taken)) = ask(index, &nearer) {
                best = Some((place(chunk), chunk, taken));
            }
        }
        best.map(|(_, chunk, taken)| (chunk, taken))
    }

    /// Full lookups share the work. A closing world's background thread
    /// can stop between searches, never partway through a claimed slot.
    fn help<'a>(
        &self,
        preferred: impl Fn(usize) -> &'a BTreeSet<BiomeId>,
        biomes: &mut dyn FnMut(&[[i32; 3]]) -> Vec<BiomeId>,
        keep_searching: &dyn Fn() -> bool,
    ) -> bool {
        while keep_searching() {
            let i = self.next.fetch_add(1, Ordering::Relaxed);
            let Some((set, _)) = self.searches.get(i) else {
                return true;
            };
            self.resolve(i, preferred(*set), biomes);
        }
        false
    }

    /// After every slot has been claimed, wait for the searches still
    /// running on other workers and assemble them in vanilla order.
    fn rings(&self, name: impl Fn(usize) -> String) -> Rings {
        let mut rings: Rings = self
            .sets
            .iter()
            .map(|&set| (name(set), Vec::new()))
            .collect();
        for ((set, _), found) in self.searches.iter().zip(&self.found) {
            if let Some(positions) = rings.get_mut(&name(*set)) {
                positions.push(*found.wait());
            }
        }
        rings
    }
}
/// Chunks kept per generation of the cache. Each player's generated area
/// reads the starts of some 2,000 chunks (its view distance plus the
/// references' reach, at view distance 10): at 65,536, a server with 200
/// players spread over the map overflowed it every few ticks and rebuilt
/// outposts' and trial chambers' jigsaws on the server thread, where natural
/// spawning asks about them. Most entries are chunks with no start.
const START_CACHE_LIMIT: usize = 262_144;
/// Chunks holding a start kept per generation. About one chunk in ninety has
/// one, and a start (a village's pieces and their jigsaws) takes some 70 KB:
/// bounded by [`START_CACHE_LIMIT`] alone, a server whose players had spread
/// over the map kept some 6,000 of them, 400 MB, a day after it started. A
/// player's surroundings hold some 20.
const START_HELD_LIMIT: usize = 2_048;
/// The limits of a sibling's cache (see [`StructureState::sibling`]): a batch of 8 x 8 chunks
/// reads the starts of the 24 x 24 chunks around it, some 7 of which hold one. A shard keeps 16
/// per generation, so a world dense with structures doesn't drop one its batch still places.
const SIBLING_CACHE_LIMIT: usize = 16_384;
const SIBLING_HELD_LIMIT: usize = 1_024;
const START_SHARDS: usize = 64;
/// Contended chunk builds a generator must have seen before `references`
/// spends a wait on halo chunks instead of idling on the busy chunk's lock
/// (see `help_halo`). Below this there is too little queueing to convert:
/// the waiter is usually alone, and halo chunks past the window are rarely
/// asked for next, so helping costs more than the wait it replaces.
const HALO_HELP_GATE: usize = 32;
/// Halo chunks one wait on a busy chunk may build at most. Bounds the
/// speculation when the busy build is a long one: the waiter helps while
/// blocked, then takes the old blocking wait.
const HALO_HELP_CAP: usize = 256;
/// Halo rings scanned for helping: just outside the 17x17 reference window
/// (rings 9..=24 by Chebyshev distance from the chunk).
const HALO_RING_MIN: i32 = 9;
const HALO_RING_MAX: i32 = 24;

/// The halo positions around a chunk in the order `references` used to
/// materialise them: ring by ring outward, each ring's perimeter in
/// `(dx, dz)` order. Generated on demand so a contended `references` call
/// pays only for the candidates it actually scans: the positions are pure
/// arithmetic on the centre, and most waits help for only a few builds (or
/// none, while the gate is closed), so building the whole 2,112-entry ring
/// list up front was pure overhead on every contended call.
struct HaloCursor {
    ring: i32,
    dx: i32,
    dz: i32,
}
impl HaloCursor {
    fn new() -> Self {
        Self {
            ring: HALO_RING_MIN,
            dx: -HALO_RING_MIN,
            dz: -HALO_RING_MIN,
        }
    }
    fn advance(&mut self) {
        self.dz += 1;
        if self.dz > self.ring {
            self.dz = -self.ring;
            self.dx += 1;
            if self.dx > self.ring {
                self.ring += 1;
                self.dx = -self.ring;
                self.dz = -self.ring;
            }
        }
    }
    fn next_position(&mut self, centre: ChunkPos) -> Option<ChunkPos> {
        while self.ring <= HALO_RING_MAX {
            let at = ChunkPos::new(
                centre.x.wrapping_add(self.dx),
                centre.z.wrapping_add(self.dz),
            );
            let on_ring = i32::max(self.dx.abs(), self.dz.abs()) == self.ring;
            self.advance();
            if on_ring {
                return Some(at);
            }
        }
        None
    }
}

/// The built starts by chunk, in shards: a lookup locks one shard for
/// reading. Each generated chunk reads the 289 start chunks around it
/// (`references`) and the server thread reads the starts of the chunks its
/// mobs and players are in; with one lock for all, the server thread waited
/// on the workers.
///
/// Each shard keeps two generations: a full one becomes the old one, and a
/// start found in the old one moves back to the new. The starts still in use
/// (the chunks around every player, which natural spawning asks about each
/// tick) stay, where clearing a full shard threw them away and players spread
/// far apart had their villages' jigsaws built again and again.
struct StartCache {
    shards: Box<[CachePadded<RwLock<StartShard>>]>,
}
struct StartShard {
    new: FxHashMap<(i32, i32), Starts>,
    old: FxHashMap<(i32, i32), Starts>,
    /// The chunks in `new` that hold a start.
    new_held: usize,
    /// Chunks, and chunks holding a start, `new` takes before it becomes the old generation.
    cache_limit: usize,
    held_limit: usize,
    /// The one list every chunk without a start shares. Most chunks have none,
    /// and each would cost an allocation. A shard has its own, so the workers
    /// don't all count references on one.
    none: Starts,
}
impl StartShard {
    fn new(cache_limit: usize, held_limit: usize) -> Self {
        Self {
            new: FxHashMap::default(),
            old: FxHashMap::default(),
            new_held: 0,
            cache_limit,
            held_limit,
            none: Starts::default(),
        }
    }
}
impl StartShard {
    /// Takes `key`'s starts out of either generation.
    fn take(&mut self, key: (i32, i32)) -> Option<Starts> {
        if let Some(found) = self.new.remove(&key) {
            self.new_held -= usize::from(!found.is_empty());
            return Some(found);
        }
        self.old.remove(&key)
    }
    /// Puts `key`, in neither generation, in the new one, which becomes the old
    /// one first when it is full ([`START_CACHE_LIMIT`], [`START_HELD_LIMIT`]).
    fn put(&mut self, key: (i32, i32), starts: Starts) {
        let held = !starts.is_empty();
        // Short of memory (`horizon_threads::memory_budget`) a generation holds fewer starts.
        // Tests take the full size: what the build machine has left is not theirs to depend on.
        let pressure = if cfg!(test) {
            horizon_threads::memory_budget::Pressure::Normal
        } else {
            horizon_threads::memory_budget::pressure()
        };
        let limit = |full| horizon_threads::memory_budget::scaled_by(full, 1, pressure);
        let cache_limit = limit(self.cache_limit);
        let held_limit = limit(self.held_limit);
        if self.new.len() >= cache_limit || held && self.new_held >= held_limit {
            self.old = std::mem::take(&mut self.new);
            self.new_held = 0;
        }
        self.new_held += usize::from(held);
        self.new.insert(key, starts);
    }
}
impl StartCache {
    fn new() -> Self {
        Self::bounded(START_CACHE_LIMIT, START_HELD_LIMIT)
    }
    /// A cache keeping `cache_limit` chunks and `held_limit` of those holding a start per
    /// generation, in all.
    fn bounded(cache_limit: usize, held_limit: usize) -> Self {
        let (cache_limit, held_limit) = (
            (cache_limit / START_SHARDS).max(1),
            (held_limit / START_SHARDS).max(1),
        );
        Self {
            shards: (0..START_SHARDS)
                .map(|_| CachePadded(RwLock::new(StartShard::new(cache_limit, held_limit))))
                .collect(),
        }
    }
    fn shard(&self, key: (i32, i32)) -> &RwLock<StartShard> {
        &self.shards[shard_of(key, START_SHARDS)]
    }
    fn contains(&self, key: (i32, i32)) -> bool {
        let read = self.shard(key).read().unwrap();
        read.new.contains_key(&key) || read.old.contains_key(&key)
    }
    fn get(&self, key: (i32, i32)) -> Option<Starts> {
        let shard = self.shard(key);
        {
            let read = shard.read().unwrap();
            if let Some(found) = read.new.get(&key) {
                return Some(found.clone());
            }
            if !read.old.contains_key(&key) {
                return None;
            }
        }
        let mut write = shard.write().unwrap();
        if let Some(found) = write.new.get(&key) {
            return Some(found.clone());
        }
        let found = write.old.remove(&key)?;
        write.put(key, found.clone());
        Some(found)
    }
    /// Which of `keys` the newer generations hold with no start, reading each
    /// shard once. Most chunks of a reference square have none, and asking for
    /// them one by one takes a lock and a shared count for each.
    fn empty_in_new<const N: usize>(&self, keys: &[(i32, i32); N]) -> [bool; N] {
        // Each shard's keys, as a list threaded through `next`.
        let mut head = [usize::MAX; START_SHARDS];
        let mut next = [usize::MAX; N];
        for (i, &key) in keys.iter().enumerate() {
            let shard = shard_of(key, START_SHARDS);
            next[i] = std::mem::replace(&mut head[shard], i);
        }
        let mut empty = [false; N];
        for (shard, &first) in self.shards.iter().zip(&head) {
            if first == usize::MAX {
                continue;
            }
            let read = shard.read().unwrap();
            let mut i = first;
            while i != usize::MAX {
                empty[i] = read.new.get(&keys[i]).is_some_and(|s| s.is_empty());
                i = next[i];
            }
        }
        empty
    }
    /// Keeps `starts` unless another thread built the same chunk's first:
    /// everyone keeps the first, so placement state on its pieces is shared.
    fn insert_first(&self, key: (i32, i32), starts: Starts) -> Starts {
        let mut shard = self.shard(key).write().unwrap();
        let kept = shard.take(key).unwrap_or_else(|| {
            if starts.is_empty() {
                shard.none.clone()
            } else {
                starts
            }
        });
        shard.put(key, kept.clone());
        kept
    }
    /// Chunks cached, and how many of them hold a start.
    fn census(&self) -> (usize, usize) {
        let mut census = (0, 0);
        for shard in &self.shards {
            let shard = shard.read().unwrap();
            census.0 += shard.new.len() + shard.old.len();
            census.1 += shard
                .new
                .values()
                .chain(shard.old.values())
                .filter(|s| !s.is_empty())
                .count();
        }
        census
    }
    fn replace(&self, key: (i32, i32), starts: Starts) {
        let mut shard = self.shard(key).write().unwrap();
        shard.take(key);
        shard.put(key, starts);
    }
    /// Drops the starts of the chunks `which` names from both generations, and the room they took.
    fn forget(&self, which: &dyn Fn(i32, i32) -> bool) {
        for shard in &self.shards {
            let mut shard = shard.write().unwrap();
            let shard = &mut *shard;
            for generation in [&mut shard.new, &mut shard.old] {
                generation.retain(|&(x, z), _| !which(x, z));
                generation.shrink_to_fit();
            }
            shard.new_held = shard.new.values().filter(|s| !s.is_empty()).count();
        }
    }
    fn clear(&self) {
        for shard in &self.shards {
            let mut shard = shard.write().unwrap();
            *shard = StartShard::new(shard.cache_limit, shard.held_limit);
        }
    }
}
