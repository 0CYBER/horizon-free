//! STRUCTURE_STARTS / STRUCTURE_REFERENCES for the chunk generator.
use super::structure_terrain::{Answer, LandContext, Request};
use super::{
    biome::BiomeId,
    block_feature::FeatureBlockBindings,
    generator::{CachePadded, ChunkWork, GeneratorData, GeneratorError, shard_of},
    structure::{
        StructureResources,
        jigsaw::PoolPiece,
        start::{
            Piece, Rings, StartContext, StructureDef, StructureKind, StructureRegistry,
            StructureStart, beardifier_across, create_starts, create_starts_with_saved, may_start,
            trim_starts, try_generate,
        },
        stronghold::{RingSearch, ring_distance},
    },
};
use horizon_core::{
    density::Beardifier, fast_hash::FxHashMap, geometry::Direction, position::ChunkPos,
};
use serde_json::Value;
use std::borrow::Cow;
use std::collections::BTreeMap;
use std::{
    collections::BTreeSet,
    sync::{
        Arc, Mutex, OnceLock, RwLock, TryLockError,
        atomic::{AtomicUsize, Ordering},
    },
};

pub(super) type Starts = Arc<Vec<Arc<StructureStart>>>;
impl StructureState {
    /// [`StartCache::census`].
    pub(super) fn start_census(&self) -> (usize, usize) {
        self.starts.census()
    }
}
/// What a [`StructureState`] and its siblings share: the level's structure definitions and
/// bindings, which no generation changes.
pub(super) struct StructureShared {
    pub(super) registry: StructureRegistry,
    pub(super) resources: Arc<StructureResources>,
    pub(super) bindings: FeatureBlockBindings,
    possible_sets: Vec<usize>,
    /// Structure indices of each decoration step, in registry order.
    pub(super) by_step: Vec<Vec<usize>>,
    /// Concentric ring positions, computed on first use and shared with
    /// later generators of the same seed and dimension.
    rings: Arc<OnceLock<Rings>>,
    /// The seed the rings are searched with when it is not the world's (a superflat world's 0).
    pub(super) ring_seed: Option<i64>,
    /// The biome source is a `FixedBiomeSource` (a single-biome world, a superflat one).
    pub(super) fixed_biome: bool,
    /// Original full-table trigger distance if an exclusion targets rings.
    ring_zone_reach: Option<i32>,
    /// The biome registry by name, for a `structure_terrain` provider's terrain.
    biome_names: super::structure_terrain::BiomeNames,
}
pub(super) struct StructureState {
    shared: Arc<StructureShared>,
    starts: StartCache,
    saved: OnceLock<Arc<super::generator::SavedStructureStarts>>,
    start_work: ChunkWork,
    /// Builds another worker was already running when asked for: how much
    /// queueing on chunk builds this generator has seen (see `references`).
    contention: AtomicUsize,
    /// Their biome searches while they are computed.
    ring_work: OnceLock<RingWork>,
    /// The level's chunk shaper, whose `keeps_piece` trims every new start
    /// (`chunk_shaper::chunk_shaper_for`).
    piece_filter: OnceLock<Arc<dyn horizon_core::chunk_shape::ChunkShaper>>,
}
impl std::ops::Deref for StructureState {
    type Target = StructureShared;
    fn deref(&self) -> &StructureShared {
        &self.shared
    }
}
/// The definitions change while the level is built (`restrict_to`, the dimension origin), not
/// after a sibling shares them.
impl std::ops::DerefMut for StructureState {
    fn deref_mut(&mut self) -> &mut StructureShared {
        Arc::get_mut(&mut self.shared).expect("structure definitions change before they are shared")
    }
}
impl StructureState {
    /// A state over `shared` with no starts, saved starts or piece filter.
    fn of(shared: StructureShared) -> Self {
        Self {
            shared: Arc::new(shared),
            starts: StartCache::new(),
            saved: OnceLock::new(),
            start_work: ChunkWork::new(),
            contention: AtomicUsize::new(0),
            ring_work: OnceLock::new(),
            piece_filter: OnceLock::new(),
        }
    }
    /// A state over the same definitions with starts of its own, empty: the pieces of a start
    /// carry one-shot placement flags, so two generators decorating different regions must not
    /// share their starts. It keeps the piece filter of this one. A sibling decorates a batch
    /// of chunks at a time, which reads the starts around it and no others, so it keeps the
    /// starts of a few batches ([`SIBLING_HELD_LIMIT`]) where the world's own generator keeps
    /// those of every player's surroundings (a start is some 70 KB: the far decoration threads
    /// held 74 MB each with the world's limits).
    pub(super) fn sibling(&self) -> Self {
        let sibling = Self {
            shared: self.shared.clone(),
            starts: StartCache::bounded(SIBLING_CACHE_LIMIT, SIBLING_HELD_LIMIT),
            saved: OnceLock::new(),
            start_work: ChunkWork::new(),
            contention: AtomicUsize::new(0),
            ring_work: OnceLock::new(),
            piece_filter: OnceLock::new(),
        };
        if let Some(filter) = self.piece_filter.get() {
            let _ = sibling.piece_filter.set(filter.clone());
        }
        sibling
    }
}

include!("generator_structures/cache.rs");

#[path = "generator_structures/biome_set.rs"]
mod biome_set;
use biome_set::{StructureBiomes, biome_set};
impl GeneratorData {
    pub(super) fn structure_biome_set(
        &self,
        value: &Value,
    ) -> Result<BTreeSet<BiomeId>, super::DecodeError> {
        biome_set(&StructureBiomes(self), value)
    }
    pub(in crate::worldgen) fn structure_block_bindings(
        &self,
    ) -> Result<FeatureBlockBindings, super::DecodeError> {
        let mut bindings = self.feature_block_bindings()?;
        // Processors that test what a block is made of read canOcclude.
        if let Some(blocks) = self
            .feature_resources
            .as_ref()
            .and_then(|r| r.blocks.as_ref())
        {
            bindings = bindings.with_block_properties(&blocks.properties)?;
        }
        Ok(bindings)
    }
}

impl StructureState {
    pub(super) fn new(
        data: &Arc<GeneratorData>,
        possible_biomes: &BTreeSet<BiomeId>,
        rings: Arc<OnceLock<Rings>>,
    ) -> Result<Option<Self>, GeneratorError> {
        let (Some(resources), Some(raw)) = (&data.structures, &data.structure_resources) else {
            return Ok(None);
        };
        let registry = StructureRegistry::new(
            &raw.structures,
            &raw.sets,
            raw.pools.clone(),
            &|value| biome_set(&StructureBiomes(data), value),
            super::structure::mod_types::mod_structure_types(),
        )?;
        let possible_sets = registry
            .sets
            .iter()
            .enumerate()
            .filter(|(_, set)| {
                set.structures
                    .iter()
                    .any(|(s, _)| !registry.structures[*s].biomes.is_disjoint(possible_biomes))
            })
            .map(|(i, _)| i)
            .collect();
        let mut by_step = vec![Vec::new(); super::structure::start::STEPS.len()];
        for (i, def) in registry.structures.iter().enumerate() {
            by_step[def.step].push(i);
        }
        let bindings = data.structure_block_bindings()?;
        let ring_zone_reach = registry.ring_zone_reach();
        let biome_names = super::structure_terrain::BiomeNames::new(data.biome_names());
        Ok(Some(Self::of(StructureShared {
            ring_zone_reach,
            biome_names,
            registry,
            resources: resources.clone(),
            bindings,
            possible_sets,
            by_step,
            rings,
            ring_seed: None,
            fixed_biome: false,
        })))
    }
    /// `FlatLevelGeneratorSettings.structureOverrides`: only the structure sets named
    /// (`minecraft:villages`) may generate.
    pub(super) fn restrict_to(&mut self, names: &[String]) {
        let shared: &mut StructureShared = self;
        let registry = &shared.registry;
        let bare = |name: &str| name.strip_prefix("minecraft:").unwrap_or(name).to_owned();
        // `lenientOptionalFieldOf`: a list naming a set that does not exist fails to decode,
        // which counts as the key being absent: every set generates.
        if names.iter().any(|name| {
            !registry
                .sets
                .iter()
                .any(|set| bare(&set.name) == bare(name))
        }) {
            return;
        }
        shared.possible_sets.retain(|&set| {
            names.iter().any(|name| {
                name.strip_prefix("minecraft:").unwrap_or(name)
                    == registry.sets[set]
                        .name
                        .strip_prefix("minecraft:")
                        .unwrap_or(&registry.sets[set].name)
            })
        });
    }
    /// Concentric ring positions of a structure set (vanilla's
    /// getRingPositionsFor), computed now if no lookup needed them yet.
    pub(super) fn ring_positions(
        &self,
        context: &mut impl StartContext,
        set: &str,
        keep_searching: &dyn Fn() -> bool,
    ) -> Option<Vec<ChunkPos>> {
        self.rings(context, keep_searching)?.get(set).cloned()
    }
    fn new_ring_work(&self, context: &impl StartContext) -> RingWork {
        let mut work = RingWork::new(self.registry.ring_searches(
            &self.possible_sets,
            self.ring_seed.unwrap_or_else(|| context.seed()),
        ));
        work.fixed = self.fixed_biome;
        work
    }
    fn ring_work(&self, context: &impl StartContext) -> &RingWork {
        self.ring_work.get_or_init(|| self.new_ring_work(context))
    }
    /// The mods' placement types name their chunks once per dimension, before any is decided.
    fn list_mod_placements(&self, context: &mut impl StartContext) {
        self.registry
            .list_mod_placements(&self.possible_sets, context.seed(), &mut |quart| {
                self.biome_names.name(context.noise_biome(quart))
            });
    }
    /// Publish only complete tables. With one biome source a later caller
    /// can finish an interrupted warmup using the same per-search results.
    fn rings(
        &self,
        context: &mut impl StartContext,
        keep_searching: &dyn Fn() -> bool,
    ) -> Option<&Rings> {
        self.list_mod_placements(context);
        if let Some(rings) = self.rings.get() {
            return Some(rings);
        }
        let work = self.ring_work(context);
        if super::structure_terrain::any_registered() {
            // One provider answer must supply every search. Discard a cancelled
            // warmup's private results instead of mixing them with another chunk.
            let _guard = work.provider.lock().unwrap();
            if let Some(rings) = self.rings.get() {
                return Some(rings);
            }
            return self.finish_rings(&self.new_ring_work(context), context, keep_searching);
        }
        self.finish_rings(work, context, keep_searching)
    }

    fn finish_rings(
        &self,
        work: &RingWork,
        context: &mut impl StartContext,
        keep_searching: &dyn Fn() -> bool,
    ) -> Option<&Rings> {
        let registry = &self.registry;
        if !work.help(
            |set| registry.ring_biomes(set),
            &mut |quarts| context.noise_biomes(quarts),
            keep_searching,
        ) {
            return None;
        }
        Some(
            self.rings
                .get_or_init(|| work.rings(|set| registry.sets[set].name.clone())),
        )
    }

    /// A recursive exclusion can revisit a set beyond the sum of the
    /// margins. Keep that sum as the original trigger, never as a cutoff
    /// on the ordered list. Providers also depend on which chunk goes first.
    fn full_ring_margin(&self) -> Option<i32> {
        self.ring_zone_reach.or_else(|| {
            super::structure_terrain::any_registered().then(|| self.registry.zone_reach())
        })
    }

    /// The ring chunk of `set` nearest to block `at` (x, z) that `accept` takes, the first in
    /// vanilla's order when several are as near. Without a completed table only the searches
    /// that can end there or nearer are resolved, where safe.
    fn nearest_ring<C: StartContext, T>(
        &self,
        context: &mut C,
        set: usize,
        at: [i32; 2],
        accept: &dyn Fn(&mut C, ChunkPos, &Rings) -> Option<T>,
    ) -> Option<(ChunkPos, T)> {
        self.list_mod_placements(context);
        if self.rings.get().is_none() && self.full_ring_margin().is_none() {
            let work = self.ring_work(context);
            let preferred = self.registry.ring_biomes(set);
            return work.nearest(set, at, &mut |index, nearer| {
                let chunk =
                    work.resolve(index, preferred, &mut |quarts| context.noise_biomes(quarts));
                let ring = Rings::from([(self.registry.sets[set].name.clone(), vec![chunk])]);
                let taken = nearer(chunk).then(|| accept(context, chunk, &ring))??;
                Some((chunk, taken))
            });
        }
        let rings = self.rings(context, &|| true)?;
        let mut best: Option<(i128, ChunkPos, T)> = None;
        for &chunk in StructureRegistry::listed_chunks(&self.registry.sets[set], rings)? {
            let distance = ring_distance(chunk, at[0], at[1]);
            if best.as_ref().is_none_or(|(least, ..)| distance < *least)
                && let Some(taken) = accept(context, chunk, rings)
            {
                best = Some((distance, chunk, taken));
            }
        }
        best.map(|(_, chunk, taken)| (chunk, taken))
    }
    /// The chunk of the concentric-ring set called `set` nearest to block `at` (x, z).
    pub(super) fn nearest_ring_position(
        &self,
        context: &mut impl StartContext,
        set: &str,
        at: [i32; 2],
    ) -> Option<ChunkPos> {
        let set = (self.ring_work(context).sets.iter().copied())
            .find(|&index| self.registry.sets[index].name == set)?;
        self.nearest_ring(context, set, at, &|_, _, _| Some(()))
            .map(|(chunk, ())| chunk)
    }

    /// Use a completed table when one exists. Otherwise resolve only the
    /// searches whose vanilla search squares can reach the chunk, where safe.
    fn rings_for(&self, context: &mut impl StartContext, chunk: ChunkPos) -> Cow<'_, Rings> {
        self.list_mod_placements(context);
        if let Some(rings) = self.rings.get() {
            return Cow::Borrowed(rings);
        }
        let registry = &self.registry;
        let work = self.ring_work(context);
        if let Some(reach) = self.full_ring_margin() {
            if work
                .searches
                .iter()
                .any(|(_, search)| search.may_land_near(chunk.x, chunk.z, reach))
            {
                return Cow::Borrowed(self.rings(context, &|| true).expect("uninterrupted search"));
            }
            return Cow::Owned(Rings::new());
        }
        Cow::Owned(work.nearby(
            chunk,
            |set| registry.sets[set].name.clone(),
            |set| registry.ring_biomes(set),
            &mut |quarts| context.noise_biomes(quarts),
        ))
    }
    /// The structures of the random-spread sets whose start chunk is `chunk`, each with
    /// [`may_start`]'s answer, for tests.
    #[cfg(test)]
    pub(super) fn may_start_answers(
        &self,
        context: &mut impl super::structure::start::StartContext,
        chunk: ChunkPos,
    ) -> Vec<(String, bool)> {
        let seed = context.seed();
        let rings = self.rings_for(context, chunk);
        let mut checks = Vec::new();
        for &si in &self.possible_sets {
            let set = &self.registry.sets[si];
            if set.spacing().is_none()
                || !(self.registry).is_structure_chunk(set, seed, chunk.x, chunk.z, &rings)
            {
                continue;
            }
            for &(s, _) in &set.structures {
                let may = may_start(
                    &self.registry,
                    &self.resources,
                    &self.bindings,
                    context,
                    s,
                    chunk,
                    self.registry.placement_seed(set, seed, chunk),
                );
                checks.push((self.registry.structures[s].name.clone(), may));
            }
        }
        checks
    }
    /// `StructureRegistry::needs_dimension_origin`: whether any set is placed
    /// by the dimension's origin chunk alone.
    pub(super) fn needs_dimension_origin(&self) -> bool {
        self.registry.needs_dimension_origin()
    }
    /// `ChunkGenerator.getOrigin` for this dimension's structure state.
    pub(super) fn set_dimension_origin(&mut self, origin: ChunkPos) {
        self.registry.set_dimension_origin(origin);
    }
    /// Drop the cached starts, so that later chunks build fresh pieces (the
    /// pieces keep per-start placement state such as a shipwreck's height).
    pub(super) fn forget_starts(&self) {
        // As before, a build already in flight can publish after this clear.
        // Do not wait for work locks or retain initialized entries here.
        self.starts.clear();
    }
    /// [`Self::forget_starts`] for the chunks `which` names.
    pub(super) fn forget_starts_of(&self, which: &dyn Fn(i32, i32) -> bool) {
        self.starts.forget(which);
    }
    /// The (cached) structure starts owned by a chunk.
    pub(super) fn starts_at(
        &self,
        context: &mut impl super::structure::start::StartContext,
        chunk: ChunkPos,
    ) -> Starts {
        self.build_starts(context, chunk, true)
            .expect("waits for another worker's build")
    }
    /// The starts a chunk owns when they are cached already, else None: nothing is read from
    /// the save and nothing is built, for a read that may load no chunk.
    pub(super) fn cached_starts_at(&self, chunk: ChunkPos) -> Option<Starts> {
        self.starts.get((chunk.x, chunk.z))
    }
    pub(super) fn set_saved_starts(&self, source: Arc<super::generator::SavedStructureStarts>) {
        let _ = self.saved.set(source);
    }
    /// Trims every start built from now on to the pieces `shaper` keeps.
    pub(super) fn set_piece_filter(&self, shaper: Arc<dyn horizon_core::chunk_shape::ChunkShaper>) {
        let _ = self.piece_filter.set(shaper);
    }
    /// `starts` trimmed by the level's chunk shaper, when it has one.
    fn trimmed(&self, starts: Vec<StructureStart>) -> Vec<StructureStart> {
        match self.piece_filter.get() {
            Some(shaper) => trim_starts(&self.registry, starts, &|b| {
                shaper.keeps_piece(b.min, b.max)
            }),
            None => starts,
        }
    }
    /// `starts_at`, or `None` when another worker is building them and
    /// `wait` is false.
    fn build_starts(
        &self,
        context: &mut impl super::structure::start::StartContext,
        chunk: ChunkPos,
        wait: bool,
    ) -> Option<Starts> {
        if let Some(found) = self.starts.get((chunk.x, chunk.z)) {
            return Some(found);
        }
        if context.is_old_chunk(chunk) {
            // Decoded once: the neighbours ask for these starts again and again.
            let starts = self.saved_starts_at(context, chunk);
            return Some(self.starts.insert_first((chunk.x, chunk.z), starts));
        }
        match self.terrain_answer(context, chunk, None) {
            Answer::Vanilla => self.build_new_starts(context, chunk, wait, true),
            // Starts the chunk saved stay, as they do for the other answers: only
            // new ones are dropped.
            Answer::NoStructures => self.build_new_starts(context, chunk, wait, false),
            Answer::Terrain(terrain) => {
                let mut land = LandContext::new(context, terrain, &self.biome_names);
                self.build_new_starts(&mut land, chunk, wait, true)
            }
        }
    }
    /// What the `structure_terrain` providers answer for `chunk`.
    fn terrain_answer(
        &self,
        context: &impl StartContext,
        chunk: ChunkPos,
        placing: Option<&str>,
    ) -> Answer {
        if !super::structure_terrain::any_registered() {
            return Answer::Vanilla;
        }
        let structures = self.possible_sets.iter().flat_map(|&set| {
            (self.registry.sets[set].structures.iter())
                .map(|&(structure, _)| self.registry.structures[structure].name.as_str())
        });
        let mut names: Vec<&str> = Vec::new();
        for name in structures {
            if !names.contains(&name) {
                names.push(name);
            }
        }
        let request = Request::new(
            context.seed(),
            chunk,
            placing,
            context.generation(),
            names,
            Some(&self.biome_names),
        );
        super::structure_terrain::answer(&request)
    }

    /// `build_starts` for a chunk with no starts built or saved: they are
    /// built now, on `context`'s biomes and heights. With `new` false only the
    /// starts the chunk saved are kept and no other is made.
    fn build_new_starts(
        &self,
        context: &mut impl super::structure::start::StartContext,
        chunk: ChunkPos,
        wait: bool,
        new: bool,
    ) -> Option<Starts> {
        static NONE: Rings = Rings::new();
        // Another worker may be resolving a shared search. Wait for it
        // before taking the chunk-work lock.
        let rings = if new {
            self.rings_for(context, chunk)
        } else {
            Cow::Borrowed(&NONE)
        };
        let possible: &[usize] = if new { &self.possible_sets } else { &[] };
        let work = self.start_work.at((chunk.x, chunk.z));
        let _work = match work.try_lock() {
            Ok(guard) => guard,
            Err(TryLockError::WouldBlock) if !wait => {
                self.contention.fetch_add(1, Ordering::Relaxed);
                return None;
            }
            Err(_) => {
                self.contention.fetch_add(1, Ordering::Relaxed);
                work.lock().unwrap()
            }
        };
        if let Some(found) = self.starts.get((chunk.x, chunk.z)) {
            return Some(found);
        }
        let saved = self.saved.get().and_then(|source| source(chunk));
        let saved = saved
            .iter()
            .flat_map(|starts| starts.iter())
            .filter_map(|(name, tag)| {
                let index = self
                    .registry
                    .structures
                    .iter()
                    .position(|s| s.name == name.to_string_lossy())?;
                read_saved_start_with_monument_offset(
                    index,
                    &self.registry.structures[index],
                    chunk,
                    tag,
                    self.saved_layout_seed(index, context, chunk),
                    &self.resources,
                    &self.bindings,
                    context.monument_offset(),
                )
            })
            .collect::<Vec<_>>();
        // Saved starts stay whole: their blocks are in the saved chunks already, and neighbours
        // still need every piece of them. Only new starts are trimmed to the shaper, each as it
        // is made, so the saved ones are told apart by origin rather than by place in the list.
        let starts = create_starts_with_saved(
            &self.registry,
            &self.resources,
            &self.bindings,
            context,
            possible,
            &rings,
            chunk,
            saved,
            |start| self.trimmed(vec![start]).pop(),
        );
        // Collected in place into the starts' own buffer, hence the shrink.
        let mut starts: Vec<_> = starts.into_iter().map(Arc::new).collect();
        starts.shrink_to_fit();
        let starts: Starts = Arc::new(starts);
        Some(self.starts.insert_first((chunk.x, chunk.z), starts))
    }
    /// `Structure.generate` for `/place structure`: the start `structure`
    /// builds in `chunk`, whether or not a structure set would place one
    /// there (vanilla calls the structure's own generate, not the set's
    /// placement, with its `biome -> true` predicate). Nothing is cached: the
    /// chunk's own starts are untouched.
    pub(super) fn structure_start(
        &self,
        context: &mut impl StartContext,
        structure: &str,
        chunk: ChunkPos,
    ) -> Option<StructureStart> {
        let index = (self.registry.structures.iter()).position(|s| s.name == structure)?;
        match self.terrain_answer(context, chunk, Some(structure)) {
            Answer::Vanilla => try_generate(
                &self.registry,
                &self.resources,
                &self.bindings,
                context,
                index,
                chunk,
                None,
            ),
            Answer::NoStructures => None,
            Answer::Terrain(terrain) => try_generate(
                &self.registry,
                &self.resources,
                &self.bindings,
                &mut LandContext::new(context, terrain, &self.biome_names),
                index,
                chunk,
                None,
            ),
        }
    }
    /// Puts a saved start of `structure` in `chunk`, in place of the one
    /// this generator builds there from the same structure sets (a set
    /// starts one structure per chunk): `pieces` as a save lists them (see
    /// `PoolPiece::from_saved`). Until the starts are forgotten.
    pub(super) fn use_saved_start(
        &self,
        context: &mut impl super::structure::start::StartContext,
        chunk: ChunkPos,
        structure: &str,
        pieces: &[Value],
    ) -> Result<(), String> {
        let index = (self.registry.structures.iter())
            .position(|s| s.name == structure)
            .ok_or_else(|| format!("unknown structure {structure}"))?;
        let pieces = (pieces.iter())
            .map(|p| PoolPiece::from_saved(p, &self.resources, &self.bindings).map(Piece::from))
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| format!("{structure} at {chunk:?}: {e}"))?;
        if pieces.is_empty() {
            return Err(format!("{structure} at {chunk:?}: no pieces"));
        }
        let def = &self.registry.structures[index];
        let sets: Vec<_> = (self.registry.sets.iter())
            .filter(|set| set.structures.iter().any(|(s, _)| *s == index))
            .collect();
        let same_set = |s: usize| {
            s == index
                || sets
                    .iter()
                    .any(|set| set.structures.iter().any(|(t, _)| *t == s))
        };
        let mut starts: Vec<_> = (self.starts_at(context, chunk).iter())
            .filter(|s| !same_set(s.structure))
            .cloned()
            .collect();
        starts.push(Arc::new(StructureStart::new(index, def, chunk, pieces)));
        self.starts.replace((chunk.x, chunk.z), Arc::new(starts));
        Ok(())
    }
}

include!("generator_structures/saved.rs");
include!("generator_structures/locate.rs");

#[cfg(test)]
#[path = "generator_structures/tests.rs"]
mod tests;
