/// A start list of one, told apart from others by identity.
fn held(x: i32) -> Starts {
    Arc::new(vec![Arc::new(StructureStart {
        structure: 0,
        name: "minecraft:village_plains".into(),
        chunk: ChunkPos::new(x, 0),
        references: 0,
        pieces: Vec::new(),
        bounding_box: horizon_core::bounding_box::BoundingBox::new([0; 3], [0; 3]),
        pieces_bounding_box: horizon_core::bounding_box::BoundingBox::new([0; 3], [0; 3]),
        has_settling_piece: false,
        has_piece_beardifier: false,
        pool_owner: None,
    })])
}

#[test]
fn start_cache_shares_one_list_among_chunks_without_a_start() {
    let cache = StartCache::new();
    let shard = shard_of((0, 0), START_SHARDS);
    let mut keys = (1..)
        .map(|x| (x, 0))
        .filter(|&k| shard_of(k, START_SHARDS) == shard);
    let [a, b] = [keys.next().unwrap(), keys.next().unwrap()];
    let first = cache.insert_first(a, Arc::new(Vec::new()));
    let second = cache.insert_first(b, Arc::new(Vec::new()));
    assert!(first.is_empty());
    assert!(Arc::ptr_eq(&first, &second));
    assert!(Arc::ptr_eq(&cache.get(a).unwrap(), &cache.get(b).unwrap()));
    assert_eq!(cache.census(), (2, 0));
}

/// Forgetting some chunks' starts drops them from both generations and leaves the others,
/// and the shard counts what it still holds.
#[test]
fn start_cache_forgets_only_the_chunks_named() {
    let cache = StartCache::bounded(START_SHARDS * 8, START_SHARDS * 8);
    let kept = held(1);
    cache.insert_first((-1, 5), kept.clone());
    // Enough chunks that shards turn over: some of these are in the old generation.
    for x in 0..START_SHARDS as i32 * 12 {
        cache.insert_first(
            (x, 5),
            if x % 2 == 0 {
                held(2)
            } else {
                Starts::default()
            },
        );
    }
    assert!(
        cache
            .shards
            .iter()
            .any(|s| !s.read().unwrap().old.is_empty())
    );
    cache.insert_first((-1, 5), kept.clone());
    cache.forget(&|x, _| x >= 0);
    assert_eq!(cache.census(), (1, 1));
    assert!(Arc::ptr_eq(&cache.get((-1, 5)).unwrap(), &kept));
    let held: usize = (cache.shards.iter())
        .map(|s| s.read().unwrap().new_held)
        .sum();
    assert_eq!(held, 1);
}

/// The start cache keeps the first starts built for a chunk, spreads a
/// chunk's 289 reference lookups over the shards, and forgets on clear.
#[test]
fn start_cache_keeps_first_and_spreads_neighbours() {
    let cache = StartCache::new();
    let first = held(1);
    let second = held(2);
    assert!(cache.get((3, -4)).is_none());
    assert!(Arc::ptr_eq(
        &cache.insert_first((3, -4), first.clone()),
        &first
    ));
    assert!(Arc::ptr_eq(&cache.insert_first((3, -4), second), &first));
    assert!(Arc::ptr_eq(&cache.get((3, -4)).unwrap(), &first));
    for (cx, cz) in [(0, 0), (-1000, 77), (i32::MAX - 8, i32::MIN + 8)] {
        let mut used = vec![0; START_SHARDS];
        for x in cx - 8..=cx + 8 {
            for z in cz - 8..=cz + 8 {
                let shard = cache.shard((x, z)) as *const _;
                let i = cache
                    .shards
                    .iter()
                    .position(|s| std::ptr::eq(&**s, shard))
                    .unwrap();
                used[i] += 1;
            }
        }
        assert!(used.iter().all(|&n| n > 0 && n < 20), "{used:?}");
    }
    cache.clear();
    assert!(cache.get((3, -4)).is_none());
}

/// The batched lookup marks only the chunks cached with no start: not the
/// ones holding a start, nor the ones never cached.
#[test]
fn start_cache_marks_the_cached_empty_chunks() {
    let cache = StartCache::new();
    let keys: [(i32, i32); 289] = std::array::from_fn(|i| (i as i32 / 17, i as i32 % 17));
    for (i, &key) in keys.iter().enumerate() {
        match i % 3 {
            0 => cache.insert_first(key, Arc::new(Vec::new())),
            1 => cache.insert_first(key, held(1)),
            _ => continue,
        };
    }
    let empty = cache.empty_in_new(&keys);
    assert_eq!(empty, std::array::from_fn(|i| i % 3 == 0));
}

/// A full shard forgets the starts nobody asked for since it last filled,
/// and keeps the ones still asked for (a player's surroundings).
#[test]
fn start_cache_keeps_the_starts_still_asked_for() {
    let cache = StartCache::new();
    let hot = held(1);
    let cold = held(2);
    let shard = shard_of((0, 0), START_SHARDS);
    let mut same_shard = (1..)
        .map(|x| (x, 0))
        .filter(|&k| shard_of(k, START_SHARDS) == shard);
    let cold_key = same_shard.next().unwrap();
    cache.insert_first((0, 0), hot.clone());
    cache.insert_first(cold_key, cold);
    // Three shards' worth of other chunks, with the hot one asked for now and then.
    for (i, key) in same_shard
        .take(3 * START_CACHE_LIMIT / START_SHARDS)
        .enumerate()
    {
        cache.insert_first(key, Arc::new(Vec::new()));
        if i % 100 == 0 {
            assert!(Arc::ptr_eq(&cache.get((0, 0)).unwrap(), &hot));
        }
    }
    assert!(Arc::ptr_eq(&cache.get((0, 0)).unwrap(), &hot));
    assert!(cache.get(cold_key).is_none());
}

/// A shard keeps at most two generations' worth of chunks holding a start, however few
/// chunks without one it holds.
#[test]
fn start_cache_bounds_the_chunks_holding_a_start() {
    let cache = StartCache::new();
    let shard = shard_of((0, 0), START_SHARDS);
    let keys: Vec<_> = (1..)
        .map(|x| (x, 0))
        .filter(|&k| shard_of(k, START_SHARDS) == shard)
        .take(3 * START_HELD_LIMIT / START_SHARDS)
        .collect();
    for &key in &keys {
        cache.insert_first(key, held(key.0));
    }
    let (chunks, lists) = cache.census();
    assert_eq!(
        (chunks, lists),
        (lists, 2 * START_HELD_LIMIT / START_SHARDS)
    );
    assert!(cache.get(keys[0]).is_none());
    assert!(cache.get(*keys.last().unwrap()).is_some());
}

#[test]
fn start_cache_counts_both_generations_and_replaces_old_starts() {
    let cache = StartCache::new();
    let key = (3, -4);
    let first = held(1);
    cache.insert_first(key, first.clone());
    {
        let mut shard = cache.shard(key).write().unwrap();
        shard.old = std::mem::take(&mut shard.new);
    }
    cache.insert_first((99, 100), Arc::new(Vec::new()));
    assert_eq!(cache.census(), (2, 1));
    assert!(Arc::ptr_eq(
        &cache.insert_first(key, Arc::new(Vec::new())),
        &first
    ));
    {
        let mut shard = cache.shard(key).write().unwrap();
        let value = shard.new.remove(&key).unwrap();
        shard.old.insert(key, value);
    }
    let replacement: Starts = Arc::new(Vec::new());
    cache.replace(key, replacement.clone());
    assert!(Arc::ptr_eq(&cache.get(key).unwrap(), &replacement));
    assert_eq!(cache.census(), (2, 0));
}

/// A ring search ends where `may_land_near` allows: on its ring chunk
/// or in the square it samples, never further.
#[test]
fn ring_searches_end_where_they_may() {
    let none = BTreeSet::new();
    for seed in [0, 1234, -77, i64::MAX] {
        for (b, search) in ring_searches(seed, 32, 3, 128).iter().enumerate() {
            // Preferred biomes on one quart at a time, in turn at each
            // corner of the square, else nowhere (the ring chunk).
            let corner = (b % 5) as i32;
            let biomes = |quarts: &[[i32; 3]]| -> Vec<BiomeId> {
                let (first, last) = (quarts[0], quarts[quarts.len() - 1]);
                let pick = match corner {
                    0 => first,
                    1 => [last[0], 0, first[2]],
                    2 => [first[0], 0, last[2]],
                    3 => last,
                    _ => [i32::MIN, 0, i32::MIN],
                };
                quarts
                    .iter()
                    .map(|q| BiomeId(u32::from(*q == pick)))
                    .collect()
            };
            let preferred: BTreeSet<BiomeId> = [BiomeId(1)].into();
            for wanted in [&preferred, &none] {
                let found = search.find(wanted, &mut { biomes });
                assert!(search.may_land_near(found.x, found.z, 0));
                assert!(!search.may_land_near(found.x + 17, found.z, 0));
            }
        }
    }
}

#[test]
fn a_chunk_resolves_only_nearby_rings_and_a_full_lookup_reuses_them() {
    // Seed 3996, no preferred biomes: the 43rd stronghold stays at
    // (501, 739). There are 127 other independent search squares.
    let work = RingWork::new(vec![(0, ring_searches(3996, 32, 3, 128))]);
    let preferred = BTreeSet::from([BiomeId(1)]);
    let name = |_: usize| "strongholds".to_owned();
    let samples = AtomicUsize::new(0);
    let sample = |quarts: &[[i32; 3]]| {
        samples.fetch_add(quarts.len(), Ordering::Relaxed);
        vec![BiomeId(0); quarts.len()]
    };
    let near = |x| work.nearby(ChunkPos::new(x, 739), name, |_| &preferred, &mut { sample });

    assert!(near(534).is_empty());
    assert_eq!(samples.load(Ordering::Relaxed), 0);
    let position = ChunkPos::new(501, 739);
    std::thread::scope(|scope| {
        for _ in 0..4 {
            scope.spawn(|| {
                assert_eq!(near(501)["strongholds"], [position]);
                assert!(near(509).is_empty());
                assert!(near(510).is_empty());
            });
        }
    });
    assert_eq!(samples.load(Ordering::Relaxed), 57 * 57);

    std::thread::scope(|scope| {
        scope.spawn(|| work.help(|_| &preferred, &mut { sample }, &|| true));
        scope.spawn(|| work.help(|_| &preferred, &mut { sample }, &|| true));
        scope.spawn(|| assert_eq!(near(501)["strongholds"], [position]));
    });
    let all = work.rings(name);
    let serial = ring_positions(3996, 32, 3, 128, &preferred, &mut |qs| {
        vec![BiomeId(0); qs.len()]
    });
    assert_eq!(all["strongholds"], serial);
    assert_eq!(samples.load(Ordering::Relaxed), 128 * 57 * 57);
}

/// `nearest` gives the nearest ring chunk, and the first of several as near, as looking
/// through the full table does, wherever the searches end and wherever one asks from.
#[test]
fn the_nearest_ring_needs_only_the_searches_that_can_be_it() {
    let preferred = BTreeSet::from([BiomeId(1)]);
    let (mut searched, mut asked) = (0, 0);
    for seed in (0..60).map(|s: i64| s.wrapping_mul(0x9E37_79B9_7F4A_7C15_u64 as i64)) {
        // One quart in 1 to 4,000 is right, so some searches end anywhere and some on their ring.
        let rare = [1, 40, 4_000][seed.rem_euclid(3) as usize];
        let sample = |quarts: &[[i32; 3]]| -> Vec<BiomeId> {
            let mix = |q: &[i32; 3]| {
                let h = (i64::from(q[0]) << 32 ^ i64::from(q[2]) ^ seed)
                    .wrapping_mul(0xFF51_AFD7_ED55_8CCD_u64 as i64);
                BiomeId(u32::from(
                    (h ^ (h as u64 >> 33) as i64).rem_euclid(rare) == 0,
                ))
            };
            quarts.iter().map(mix).collect()
        };
        let work = RingWork::new(vec![(0, ring_searches(seed, 32, 3, 128))]);
        let table = ring_positions(seed, 32, 3, 128, &preferred, &mut { sample });
        // Each search has its own random: in any order they end where they do in a row.
        for i in (0..128).rev() {
            assert_eq!(work.resolve(i, &preferred, &mut { sample }), table[i]);
        }
        let middle = |i: usize| [table[i].x * 16 + 8, table[i].z * 16 + 8];
        // Near and far, on a stronghold, and midway between two of them, where both are as near.
        let mut places = vec![[0, 0], [-1, 16], [30_000_000 - 1, -30_000_000]];
        places.extend((0..128).map(middle));
        places.extend((1..128).map(|i| {
            let (a, b) = (middle(i - 1), middle(i));
            [(a[0] + b[0]) / 2, (a[1] + b[1]) / 2]
        }));
        places.extend((-6..=6).flat_map(|x| (-6..=6).map(move |z| [x * 4_001, z * 3_989])));
        for at in places {
            // Also when some of them are refused, as a map refuses one it has shown before.
            for refuse in [0, 2, 7] {
                let taken = |i: usize| refuse == 0 || !i.is_multiple_of(refuse);
                let from = |c: ChunkPos| ring_distance(c, at[0], at[1]);
                let full = (0..table.len())
                    .filter(|&i| taken(i))
                    .min_by_key(|&i| (from(table[i]), i));
                let found = work.nearest(0, at, &mut |i, nearer| {
                    searched += 1;
                    (taken(i) && nearer(table[i])).then_some((table[i], i))
                });
                assert_eq!(found.map(|f| f.1), full, "seed {seed} from {at:?}");
                asked += 1;
            }
        }
    }
    assert!(
        searched < asked * 8,
        "{searched} searches for {asked} questions"
    );
}

/// A caller may ask from anywhere: the squares of such distances don't fit an `i64`.
#[test]
fn the_nearest_ring_is_right_from_the_ends_of_the_coordinates() {
    let chunk = ChunkPos::new(-100, 100);
    let from = |chunk: i32, block: i32| i128::from(chunk) * 16 + 8 - i128::from(block);
    let (x, z) = (from(-100, i32::MAX), from(100, i32::MIN));
    let far = ring_distance(chunk, i32::MAX, i32::MIN);
    assert_eq!(far, x * x + z * z);
    assert!(far > i128::from(i64::MAX));
    let searches = ring_searches(1, 32, 3, 128);
    let ring = |i: usize| searches[i].find(&BTreeSet::new(), &mut |q| vec![BiomeId(0); q.len()]);
    let work = RingWork::new(vec![(0, searches.clone())]);
    for x in [i32::MIN, i32::MAX] {
        for z in [i32::MIN, i32::MAX] {
            let full = (0..128).min_by_key(|&i| (ring_distance(ring(i), x, z), i));
            let found = work.nearest(0, [x, z], &mut |i, nearer| {
                nearer(ring(i)).then_some((ring(i), i))
            });
            assert_eq!(found.map(|f| f.1), full, "from {x}, {z}");
        }
    }
}

/// A search asked later can end exactly as near as the best so far. When it comes first in
/// vanilla's order it is the one.
#[test]
fn a_ring_as_near_and_earlier_in_the_order_is_still_asked_for() {
    let mut ties = 0;
    for seed in 0..40 {
        let searches = ring_searches(seed, 32, 3, 128);
        let work = RingWork::new(vec![(0, searches.clone())]);
        for i in 0..127 {
            let (early, late) = (&searches[i], &searches[i + 1]);
            let least = early.least_distance(8, 8);
            if late.least_distance(8, 8) >= least {
                continue;
            }
            // Where each may end: the earlier one as near as it can, the later one just as near.
            let ends = |search: &RingSearch| {
                let ring = search.find(&BTreeSet::new(), &mut |q| vec![BiomeId(0); q.len()]);
                (-8..=8)
                    .flat_map(|x| (-8..=8).map(move |z| ChunkPos::new(ring.x + x, ring.z + z)))
                    .find(|end| ring_distance(*end, 8, 8) == least)
            };
            let (Some(first), Some(second)) = (ends(early), ends(late)) else {
                continue;
            };
            let found = work.nearest(0, [8, 8], &mut |index, nearer| {
                let end = match index {
                    _ if index == i => first,
                    _ if index == i + 1 => second,
                    _ => return None,
                };
                nearer(end).then_some((end, index))
            });
            assert_eq!(
                found,
                Some((first, i)),
                "seed {seed}, searches {i} and {}",
                i + 1
            );
            ties += 1;
        }
    }
    assert!(ties > 0);
}

#[test]
fn stopping_background_search_leaves_the_rest_for_a_full_lookup() {
    let mut work = RingWork::new(vec![(0, ring_searches(1234, 32, 3, 8))]);
    work.fixed = true;
    let preferred = BTreeSet::from([BiomeId(1)]);
    let samples = std::cell::Cell::new(0);
    let sample = |quarts: &[[i32; 3]]| {
        samples.set(samples.get() + quarts.len());
        vec![BiomeId(1); quarts.len()]
    };
    assert!(!work.help(|_| &preferred, &mut { sample }, &|| samples.get() < 2));
    assert_eq!(samples.get(), 2);
    assert!(work.help(|_| &preferred, &mut { sample }, &|| true));
    assert_eq!(samples.get(), 8);
    let expected: Vec<_> = ring_searches(1234, 32, 3, 8)
        .iter()
        .map(|s| s.find_fixed(&preferred, &mut |_| vec![BiomeId(1)]))
        .collect();
    assert_eq!(work.rings(|_| "fixed".to_owned())["fixed"], expected);
}

/// Searches shared between threads give the positions of one thread
/// running them in order, set by set.
#[test]
fn ring_work_shared_between_threads_matches_serial_search() {
    let preferred: BTreeSet<BiomeId> = (0..20).map(|b| BiomeId(b * 3)).collect();
    let biomes = |quarts: &[[i32; 3]]| -> Vec<BiomeId> {
        quarts
            .iter()
            .map(|q| BiomeId((q[0].wrapping_mul(31) ^ q[2].wrapping_mul(17)).rem_euclid(64) as u32))
            .collect()
    };
    let none = BTreeSet::new();
    for seed in [0, 1234, -77, i64::MAX] {
        let work = RingWork::new(vec![
            (0, ring_searches(seed, 32, 3, 128)),
            (1, ring_searches(seed ^ 5, 10, 4, 0)),
            (2, ring_searches(seed.wrapping_add(1), 20, 5, 40)),
        ]);
        let sets = [&preferred, &none, &preferred];
        std::thread::scope(|scope| {
            for _ in 0..4 {
                scope.spawn(|| work.help(|set| sets[set], &mut { biomes }, &|| true));
            }
        });
        let rings = work.rings(|set| format!("set{set}"));
        let serial = |s: i64, distance, spread, count, preferred| {
            ring_positions(s, distance, spread, count, preferred, &mut { biomes })
        };
        assert_eq!(rings["set0"], serial(seed, 32, 3, 128, &preferred));
        assert_eq!(rings["set1"], Vec::new());
        assert_eq!(
            rings["set2"],
            serial(seed.wrapping_add(1), 20, 5, 40, &preferred)
        );
    }
}

#[derive(Default)]
struct StartProbe {
    queried: Mutex<Vec<ChunkPos>>,
    release: Mutex<Option<(ChunkPos, mpsc::Sender<()>)>>,
}
impl JigsawContext for StartProbe {
    fn min_y(&self) -> i32 {
        -64
    }
    fn max_y(&self) -> i32 {
        320
    }
    fn base_height(&mut self, _x: i32, _z: i32, _kind: HeightmapType) -> i32 {
        63
    }
    fn column_has_valid_biome(&mut self, _x: i32, _z: i32, _min_y: i32, _max_y: i32) -> bool {
        true
    }
}
impl StartContext for StartProbe {
    fn is_old_chunk(&self, chunk: ChunkPos) -> bool {
        self.queried.lock().unwrap().push(chunk);
        if let Some((_, tx)) = self.release.lock().unwrap().take_if(|(at, _)| *at == chunk) {
            let _ = tx.send(());
        }
        false
    }
    fn seed(&self) -> i64 {
        12345
    }
    fn sea_level(&self) -> i32 {
        63
    }
    fn base_column(&mut self, _x: i32, _z: i32, _kind: HeightmapType) -> Vec<bool> {
        unimplemented!("not called when possible_sets is empty")
    }
    fn base_columns_by(
        &mut self,
        _x: i32,
        _z: i32,
        _count: usize,
        _kind: &dyn Fn(usize) -> HeightmapType,
    ) -> Vec<Vec<bool>> {
        unimplemented!("not called when possible_sets is empty")
    }
    fn noise_column_into(&mut self, _x: i32, _z: i32, _column: &mut dyn NoiseColumnTarget) {
        unimplemented!("not called when possible_sets is empty")
    }
    fn cold_enough_to_snow(&mut self, _biome: BiomeId, _pos: [i32; 3]) -> bool {
        unimplemented!("not called when possible_sets is empty")
    }
    fn generation(&self) -> WorldGenerationContext {
        WorldGenerationContext::new(-64, 384, 63)
    }
    fn noise_biome(&mut self, _quart: [i32; 3]) -> BiomeId {
        unimplemented!("not called when possible_sets is empty")
    }
    fn noise_biomes(&mut self, _quarts: &[[i32; 3]]) -> Vec<BiomeId> {
        unimplemented!("not called when possible_sets is empty")
    }
    fn set_valid_biomes(&mut self, _biomes: Option<&BTreeSet<BiomeId>>) {
        unimplemented!("not called when possible_sets is empty")
    }
}

/// When one or more chunks in the 17×17 reference window are being built by
/// another worker, the two-pass `deferred` path emits starts in the exact
/// same grid order as the uncontended single-pass path (before the
/// `LongOpenHashSet` per-structure reorder step runs).
#[test]
fn references_preserves_grid_order_across_busy_and_deferred_chunks() {
    type CaseEntry<'a> = (ChunkPos, &'a [(usize, BoundingBox)]);

    let names = ["minecraft:air", "minecraft:cave_air", "minecraft:void_air"];
    let blocks = default_blocks(&names);
    let make_state = || {
        let registry = StructureRegistry::new(
            &BTreeMap::new(),
            &BTreeMap::new(),
            BTreeMap::new(),
            &|_| Ok(BTreeSet::new()),
            mod_structure_types(),
        )
        .unwrap();
        let resources = StructureResources::new(
            blocks,
            StateTransforms::default(),
            std::path::Path::new("unused"),
            BTreeMap::new(),
            &BTreeMap::new(),
        );
        let bindings = FeatureBlockBindings::new(blocks, BTreeSet::new()).unwrap();
        let rings = Arc::new(OnceLock::new());
        rings.set(Rings::new()).unwrap();
        StructureState::of(StructureShared {
            registry,
            resources: Arc::new(resources),
            bindings,
            possible_sets: Vec::new(),
            by_step: vec![Vec::new(); crate::worldgen::structure::start::STEPS.len()],
            rings,
            ring_seed: None,
            fixed_biome: false,
            ring_zone_reach: None,
            biome_names: crate::worldgen::structure_terrain::BiomeNames::new(&[]),
        })
    };

    let hit = BoundingBox::new([0, 0, 0], [15, 10, 15]);
    let miss = BoundingBox::new([100, 0, 100], [115, 10, 115]);
    let make_starts = |chunk: ChunkPos, specs: &[(usize, BoundingBox)]| -> Starts {
        Arc::new(
            specs
                .iter()
                .map(|&(structure, bounding_box)| {
                    Arc::new(StructureStart {
                        structure,
                        name: format!("test:s{structure}"),
                        chunk,
                        references: 0,
                        pieces: Vec::new(),
                        bounding_box,
                        pieces_bounding_box: horizon_core::bounding_box::BoundingBox::new(
                            [0; 3], [0; 3],
                        ),
                        has_settling_piece: false,
                        has_piece_beardifier: false,
                        pool_owner: None,
                    })
                })
                .collect(),
        )
    };
    let summary = |starts: &[Arc<StructureStart>]| -> Vec<(usize, ChunkPos)> {
        starts.iter().map(|s| (s.structure, s.chunk)).collect()
    };

    let target = ChunkPos::new(0, 0);
    let trigger = ChunkPos::new(8, 8);

    let run_case =
        |precached: &[CaseEntry<'_>], busy: &[CaseEntry<'_>], expected: &[(usize, ChunkPos)]| {
            let state = make_state();
            for &(chunk, specs) in precached {
                state
                    .starts
                    .insert_first((chunk.x, chunk.z), make_starts(chunk, specs));
            }
            let busy_entries: Vec<(ChunkPos, Starts)> = busy
                .iter()
                .map(|&(chunk, specs)| (chunk, make_starts(chunk, specs)))
                .collect();

            let (tx_ready, rx_ready) = mpsc::channel();
            let (tx_release, rx_release) = mpsc::channel();
            let state_ref = &state;
            let busy_ref = &busy_entries;

            let (contended, queried) = std::thread::scope(|scope| {
                scope.spawn(move || {
                    let locks: Vec<Arc<Mutex<()>>> = busy_ref
                        .iter()
                        .map(|(chunk, _)| state_ref.start_work.at((chunk.x, chunk.z)))
                        .collect();
                    let guards: Vec<_> = locks.iter().map(|lock| lock.lock().unwrap()).collect();
                    let _ = tx_ready.send(());
                    if rx_release.recv().is_ok() {
                        for (chunk, starts) in busy_ref {
                            state_ref
                                .starts
                                .insert_first((chunk.x, chunk.z), starts.clone());
                        }
                    }
                    drop(guards);
                });
                let mut context = StartProbe {
                    release: Mutex::new(Some((trigger, tx_release))),
                    ..Default::default()
                };
                rx_ready.recv().unwrap();
                let out = state.references(&mut context, target);
                (out, context.queried.into_inner().unwrap())
            });

            // Every busy chunk was queried before the trigger chunk released its lock,
            // proving Pass 1 observed `WouldBlock` and entered the two-pass `deferred` path.
            let trigger_pos = queried
                .iter()
                .position(|&c| c == trigger)
                .expect("trigger chunk must be queried during pass one");
            for &(chunk, _) in busy {
                let busy_pos = queried
                    .iter()
                    .position(|&c| c == chunk)
                    .expect("busy chunk must be queried during pass one");
                assert!(
                    busy_pos < trigger_pos,
                    "busy chunk {chunk:?} must hit pass one before locks are released"
                );
            }

            // Now all 289 chunks are cached and uncontended: the single-pass fast path
            // must produce the exact same order.
            let mut idle = StartProbe::default();
            let uncontended = state.references(&mut idle, target);
            assert!(
                idle.queried.into_inner().unwrap().is_empty(),
                "uncontended pass must hit cached starts for all 289 chunks"
            );

            let contended_summary = summary(&contended);
            let uncontended_summary = summary(&uncontended);
            assert_eq!(contended_summary, uncontended_summary);
            assert_eq!(contended_summary.as_slice(), expected);
        };

    // Case 1: slots before the first busy chunk (emitted in pass one),
    // multiple busy chunks (with multiple starts and an empty busy chunk),
    // deferred slots between and after busy chunks (including `(0, 0)`),
    // non-intersecting boxes before and after busy chunks, and 5 starts of
    // structure 0 whose chunk keys all collide in bucket 0 of `LongOpenHashSet`
    // so that out-of-order emission changes the reordered output.
    run_case(
        &[
            (ChunkPos::new(-8, -8), &[(1, hit)]),
            (ChunkPos::new(-6, -3), &[(0, hit)]),
            (ChunkPos::new(-4, 5), &[(2, hit)]),
            (ChunkPos::new(-3, 2), &[(3, miss)]),
            (ChunkPos::new(-2, -7), &[(0, hit)]),
            (ChunkPos::new(0, 0), &[(6, hit)]),
            (ChunkPos::new(0, 3), &[(3, miss)]),
            (ChunkPos::new(2, -4), &[(7, hit)]),
            (ChunkPos::new(6, -1), &[(9, hit)]),
            (ChunkPos::new(8, 7), &[(0, hit)]),
        ],
        &[
            (ChunkPos::new(-2, -8), &[(0, hit), (4, hit)]),
            (ChunkPos::new(1, 1), &[]),
            (ChunkPos::new(4, 2), &[(0, hit), (8, hit)]),
        ],
        &[
            (1, ChunkPos::new(-8, -8)),
            (0, ChunkPos::new(8, 7)),
            (2, ChunkPos::new(-4, 5)),
            (0, ChunkPos::new(4, 2)),
            (4, ChunkPos::new(-2, -8)),
            (0, ChunkPos::new(-2, -7)),
            (6, ChunkPos::new(0, 0)),
            (7, ChunkPos::new(2, -4)),
            (0, ChunkPos::new(-2, -8)),
            (8, ChunkPos::new(4, 2)),
            (9, ChunkPos::new(6, -1)),
            (0, ChunkPos::new(-6, -3)),
        ],
    );

    // Case 2: the very first slot `(-8, -8)` and `(0, 0)` (which matches
    // `busy`'s zero-initialized sentinel and `LongOpenHashSet`'s zero key)
    // are busy, so every non-busy start is deferred to pass two.
    run_case(
        &[
            (ChunkPos::new(-6, -3), &[(0, hit)]),
            (ChunkPos::new(-2, -8), &[(0, hit), (1, hit)]),
            (ChunkPos::new(-2, -7), &[(0, hit)]),
            (ChunkPos::new(4, 2), &[(0, hit)]),
            (ChunkPos::new(8, 7), &[(0, hit), (2, hit)]),
        ],
        &[
            (ChunkPos::new(-8, -8), &[(3, hit)]),
            (ChunkPos::new(0, 0), &[(0, hit), (4, hit)]),
        ],
        &[
            (3, ChunkPos::new(-8, -8)),
            (0, ChunkPos::new(0, 0)),
            (0, ChunkPos::new(8, 7)),
            (1, ChunkPos::new(-2, -8)),
            (0, ChunkPos::new(4, 2)),
            (0, ChunkPos::new(-2, -7)),
            (4, ChunkPos::new(0, 0)),
            (0, ChunkPos::new(-2, -8)),
            (0, ChunkPos::new(-6, -3)),
            (2, ChunkPos::new(8, 7)),
        ],
    );
}

/// The lazy halo cursor yields exactly the positions the materialised
/// ring list held, in the same order, for any centre.
#[test]
fn halo_cursor_matches_materialised_rings() {
    for centre in [
        ChunkPos::new(0, 0),
        ChunkPos::new(3, -2),
        ChunkPos::new(i32::MAX - 30, i32::MIN + 30),
    ] {
        let mut expected = Vec::new();
        for r in 9i32..=24 {
            for dx in -r..=r {
                for dz in -r..=r {
                    if i32::max(dx.abs(), dz.abs()) == r {
                        expected.push(ChunkPos::new(
                            centre.x.wrapping_add(dx),
                            centre.z.wrapping_add(dz),
                        ));
                    }
                }
            }
        }
        let mut cursor = HaloCursor::new();
        let mut got = Vec::new();
        while let Some(at) = cursor.next_position(centre) {
            got.push(at);
        }
        assert_eq!(got.len(), 2112, "sum of ring perimeters 9..=24");
        assert_eq!(got, expected);
        assert!(cursor.next_position(centre).is_none());
    }
}

/// Helping stays off below the contention gate, builds halo chunks in
/// cursor order at the gate up to the per-wait cap, and does not help
/// for a chunk whose starts are already there.
#[test]
fn halo_helping_stays_off_below_the_gate_and_stops_at_the_cap() {
    let names = ["minecraft:air", "minecraft:cave_air", "minecraft:void_air"];
    let blocks = default_blocks(&names);
    let make_state = |contention: usize| {
        let registry = StructureRegistry::new(
            &BTreeMap::new(),
            &BTreeMap::new(),
            BTreeMap::new(),
            &|_| Ok(BTreeSet::new()),
            mod_structure_types(),
        )
        .unwrap();
        let resources = StructureResources::new(
            blocks,
            StateTransforms::default(),
            std::path::Path::new("unused"),
            BTreeMap::new(),
            &BTreeMap::new(),
        );
        let bindings = FeatureBlockBindings::new(blocks, BTreeSet::new()).unwrap();
        let rings = Arc::new(OnceLock::new());
        rings.set(Rings::new()).unwrap();
        {
            let mut state = StructureState::of(StructureShared {
                registry,
                resources: Arc::new(resources),
                bindings,
                possible_sets: Vec::new(),
                by_step: vec![Vec::new(); crate::worldgen::structure::start::STEPS.len()],
                rings,
                ring_seed: None,
                fixed_biome: false,
                ring_zone_reach: None,
                biome_names: crate::worldgen::structure_terrain::BiomeNames::new(&[]),
            });
            state.contention = AtomicUsize::new(contention);
            state
        }
    };

    let centre = ChunkPos::new(0, 0);
    let at = ChunkPos::new(1, 1);
    let mut halo = HaloCursor::new();
    let mut expected_halo = Vec::new();
    while let Some(cand) = halo.next_position(centre) {
        expected_halo.push(cand);
    }

    // Below the gate: nothing is built, whatever the cursor state.
    let state = make_state(HALO_HELP_GATE - 1);
    let mut probe = StartProbe::default();
    assert_eq!(
        state.help_halo(&mut probe, centre, at, &mut HaloCursor::new()),
        0
    );
    assert!(
        probe.queried.into_inner().unwrap().is_empty(),
        "below the gate no halo build is even attempted"
    );
    let first = expected_halo[0];
    assert!(state.starts.get((first.x, first.z)).is_none());

    // At the gate: builds in cursor order and stops at the cap, without
    // building the busy chunk itself.
    let state = make_state(HALO_HELP_GATE);
    let mut probe = StartProbe::default();
    let helped = state.help_halo(&mut probe, centre, at, &mut HaloCursor::new());
    assert_eq!(helped, HALO_HELP_CAP);
    let queried = probe.queried.into_inner().unwrap();
    assert_eq!(queried.as_slice(), &expected_halo[..HALO_HELP_CAP]);
    for cand in &expected_halo[..HALO_HELP_CAP] {
        assert!(state.starts.get((cand.x, cand.z)).is_some());
    }
    let beyond = expected_halo[HALO_HELP_CAP];
    assert!(state.starts.get((beyond.x, beyond.z)).is_none());
    assert!(state.starts.get((at.x, at.z)).is_none());

    // Once the busy chunk's starts are there, helping stops at once.
    state
        .starts
        .insert_first((at.x, at.z), Arc::new(Vec::new()));
    let mut probe = StartProbe::default();
    assert_eq!(
        state.help_halo(&mut probe, centre, at, &mut HaloCursor::new()),
        0
    );
    assert!(probe.queried.into_inner().unwrap().is_empty());
}
