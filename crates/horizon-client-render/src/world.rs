//! Resident client world: streamed chunk columns plus the bookkeeping the game
//! loop needs to relight and remesh after edits.
use crate::{
    chunk::{Chunk, ColumnLayout, LevelShape},
    fast_hash::{FxHashMap, FxHashSet},
    section_mask::SectionMask,
};
use horizon_core::chunk_alias::LevelAlias;
use horizon_core::random::{LegacyRandom, LevelRandom};
use horizon_world::registry::BlockStateId;
use std::sync::{Arc, OnceLock};

mod path_type_cache;
mod pending_entity;
mod remesh;
pub use pending_entity::{EntityLoadReason, PendingEntity};

mod modified;
pub use modified::{ChunkMark, ModifiedChunks};

/// Sections (x, section index, z) waiting to be remeshed, kept by column
/// (a bit per section index), so the mesh scheduler looks at each column once
/// rather than at every section of it.
#[derive(Clone, Debug, Default)]
pub struct DirtySections {
    columns: crate::fast_hash::FxHashMap<(i32, i32), SectionMask>,
}
impl DirtySections {
    pub fn insert(&mut self, (x, sy, z): (i32, i32, i32)) {
        debug_assert!((0..SectionMask::CAPACITY as i32).contains(&sy));
        self.columns.entry((x, z)).or_default().insert(sy as usize);
    }
    /// Mark all sections in `mask` dirty for column `(x, z)`.
    pub fn insert_column_mask(&mut self, (x, z): (i32, i32), mask: SectionMask) {
        *self.columns.entry((x, z)).or_default() |= mask;
    }
    pub fn contains(&self, &(x, sy, z): &(i32, i32, i32)) -> bool {
        (0..SectionMask::CAPACITY as i32).contains(&sy)
            && self
                .columns
                .get(&(x, z))
                .is_some_and(|m| m.contains(sy as usize))
    }
    /// Remove a single section index, pruning its column entry if empty.
    pub fn remove(&mut self, (x, sy, z): (i32, i32, i32)) -> bool {
        if !(0..SectionMask::CAPACITY as i32).contains(&sy) {
            return false;
        }
        let Some(mask) = self.columns.get_mut(&(x, z)) else {
            return false;
        };
        let had = mask.contains(sy as usize);
        mask.remove(sy as usize);
        if mask.is_empty() {
            self.columns.remove(&(x, z));
        }
        had
    }
    /// The dirty section indexes of column (x, z).
    pub fn column(&self, x: i32, z: i32) -> SectionMask {
        self.columns.get(&(x, z)).copied().unwrap_or_default()
    }
    /// The dirty section indexes of column (x, z), removed.
    pub fn take_column(&mut self, x: i32, z: i32) -> SectionMask {
        self.columns.remove(&(x, z)).unwrap_or_default()
    }
    /// Keep the columns `keep` accepts.
    pub fn retain_columns(&mut self, mut keep: impl FnMut(i32, i32) -> bool) {
        self.retain_masks(|(x, z), _| keep(x, z));
    }
    /// Visit each dirty column with its sections, removing those no longer queued.
    pub(crate) fn retain_masks(&mut self, mut keep: impl FnMut((i32, i32), SectionMask) -> bool) {
        self.columns.retain(|&key, mask| keep(key, *mask));
    }
    /// The columns holding dirty sections, with their section indexes.
    pub fn columns(&self) -> impl Iterator<Item = ((i32, i32), SectionMask)> + '_ {
        self.columns.iter().map(|(&c, &m)| (c, m))
    }
    pub fn clear(&mut self) {
        self.columns.clear();
    }
    pub fn is_empty(&self) -> bool {
        self.columns.is_empty()
    }
    /// How many sections are dirty.
    pub fn len(&self) -> usize {
        self.columns.values().map(SectionMask::len).sum()
    }
}
/// The most writes [`World::recorder_writes`] holds between two takes.
pub const RECORDER_WRITES_KEPT: usize = 1 << 16;

/// The order of the anticheat recorder's writes and chunks put in whole, which it is told of in
/// two lists ([`World::recorder_writes`], `ChunkMap::recorder_loads`) and must read as one.
static RECORDER_ORDER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// The next place in [`RECORDER_ORDER`].
pub fn recorder_order() -> u64 {
    RECORDER_ORDER.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

pub struct World {
    // Initialized only for a logical server level, then borrowed by every AI worker.
    path_type_cache: OnceLock<path_type_cache::PathTypeCache>,
    // Neighbour scans are independent of raw path-type cache eviction.
    static_path_type_cache: OnceLock<Box<[path_type_cache::StaticEntry]>>,
    /// The dimension type's fire-source tag, resolved at entry and data reload.
    pub infiniburn: Option<Arc<horizon_world::level::data::BlockSet>>,
    /// The `#horizon:golem_heads` block tag, resolved at entry and data reload.
    pub golem_heads: Option<Arc<horizon_world::level::data::BlockSet>>,
    /// Server-owned mod data attached to this dimension.
    pub attachments: horizon_mod_runtime::attachments::Attachments,
    /// Mod-owned watered areas; never serialized with the world.
    pub water_tickets: horizon_mod_runtime::water_tickets::WaterTickets,
    /// The holders lent to mods since the last flush, whose synced changes
    /// `flush_attachment_sync` sends.
    pub attachment_syncs: FxHashSet<horizon_mod_runtime::attachments::Holder>,
    /// Block entities a moving piston landed since the last flush, whose
    /// synced attachments `flush_attachment_sync` sends whole (arismoko/horizon#3184).
    pub attachment_landings: FxHashSet<horizon_mod_runtime::attachments::Holder>,
    /// The capability generations mods' providers advanced here
    /// (`level_invalidate_capabilities`), which kept capabilities compare.
    pub capability_generations: horizon_mod_runtime::capability_generations::CapabilityGenerations,
    /// The level's build range and skylight (its dimension type); its
    /// chunks hold `shape.column()`.
    pub shape: LevelShape,
    /// The chunk generator that built this server level (`BuiltInRegistries.CHUNK_GENERATOR`:
    /// `minecraft:noise`, `minecraft:flat`, `minecraft:debug`, or a mod's registered generator
    /// id). `None` before a server level is built or on a client.
    pub generator_type: Option<horizon_core::identifier::Identifier>,
    pub fast_lava: bool,
    pub chunks: crate::chunk_map::ChunkMap,
    /// Centre and storage radius of a live ClientChunkCache. A column in an
    /// old slot outside this window is retained but absent from gameplay.
    pub client_chunk_window: Option<((i32, i32), u32)>,
    pub random: LevelRandom,
    pub revision: u64,
    /// For a region's world: the level's `revision` when it was lent, so that what the region wrote adds to the
    /// level's count on its way back instead of hiding behind another region's.
    pub lent_revision: u64,
    pub health_rules: HealthRules,
    pub air: BlockStateId,
    /// Sections whose geometry changed and need remeshing.
    pub dirty_sections: DirtySections,
    /// Sections dirtied by individual block edits (`World::set_block`),
    /// rebuilt synchronously before the frame draws (`SectionRenderDispatcher.rebuildSectionSync`)
    /// so a placed or broken block appears on the same frame as its selection outline.
    pub immediate_sections: DirtySections,
    /// The block states client mods have drawn in place of the stored ones, never part of `chunks`.
    pub ghosts: Arc<crate::ghost_blocks::GhostBlocks>,
    /// Nesting depth of active local player block-edit scopes; only writes made while `> 0`
    /// are recorded in `immediate_sections`.
    player_edit_depth: u32,
    /// Chunks whose light must be recomputed.
    pub dirty_light: crate::fast_hash::FxHashSet<(i32, i32)>,
    /// Chunks where a block edit was lit while a chunk next to them was not in this world (the edge of a region's
    /// part of the level): the light the edit sent that way was not applied. When the world gets the missing
    /// chunk (the region merges with its neighbour or comes home), the chunks around are lit again
    /// ([`World::take_back`]).
    pub seam_light: crate::fast_hash::FxHashSet<(i32, i32)>,
    /// Edits on lit chunks (position, old state, new state), relit
    /// incrementally by streaming.
    pub light_edits: Vec<((i32, i32, i32), u32, u32)>,
    /// Where each light check queued since the last ask sits in `light_edits`, so a repeated
    /// check at the same position queues nothing, as `LevelLightEngine.checkBlock` queues into a
    /// set. An index that no longer holds its position (drained, rolled back) is ignored.
    pub light_checks: crate::fast_hash::FxHashMap<(i32, i32, i32), usize>,
    /// Saved entities of chunks that just loaded, spawned by the game.
    pub loaded_entities: Vec<((i32, i32), Vec<PendingEntity>)>,
    /// Chunks loaded since the level's last pass, their entity sections not
    /// ready yet (`PersistentEntitySectionManager`'s PENDING), empty ones too:
    /// the pass ends by readying them (`processPendingLoads`).
    pub entities_pending: FxHashSet<(i32, i32)>,
    /// Chunks that just came into this level from a worker, and whether each
    /// was generated rather than read from the save: the game tells native mods.
    pub loaded_chunks: Vec<(i32, i32, bool)>,
    /// Chunks changed since the last save.
    pub modified: ModifiedChunks,
    /// Block entities, and the order they tick in.
    pub block_entities: crate::block_entities::BlockEntities,
    /// Carrier transfer fences: the world cells and carriers locked
    /// while a carrier operation runs between prepared and committed
    /// (the game's carrier transfers). Empty, one load, when no
    /// operation is in flight.
    pub carrier_fences: crate::carrier_fences::Fences,
    /// Whether the world's `data/` folder already existed when the
    /// world opened — the carrier store's first-use gate. Captured at
    /// open, not at transfer time, so a folder created this session
    /// (by the first save, say) cannot pass for an old one.
    pub carrier_data_existed_at_open: bool,
    /// Each chest's `ContainerOpenersCounter`: opener count and largest
    /// interaction range.
    pub chest_openers: FxHashMap<(i32, i32, i32), (i32, f64)>,
    /// `BaseContainerBlockEntity.name`: custom names of container block entities, keyed by
    /// stored position ([`Self::block_name`] and [`Self::set_block_name`] map a position first).
    pub block_names: FxHashMap<(i32, i32, i32), horizon_core::nbt::Tag>,
    /// States (by id) whose writes are recorded in `watched_writes` (sculk
    /// blocks, which need a block entity).
    pub watched: Vec<bool>,
    /// The mesher reads blocks two above a face ([`crate::connected::ConnectedTextures::reads_two_above`]).
    pub mesh_reads_two_above: bool,
    /// Writes of watched states: position, previous and new state.
    pub watched_writes: Vec<((i32, i32, i32), u32, u32)>,
    /// `ChunkAccess.inhabitedTime` of resident chunks: ticks a player spent
    /// within spawning range (local difficulty).
    pub inhabited: FxHashMap<(i32, i32), i64>,
    pub game_time: i64,
    pub day_time: i64,
    /// The End's world clock (`WorldClocks.THE_END`, the End sky flash's), saved apart from
    /// the game time and, like every clock, still while `advance_time` is off.
    pub end_clock: i64,
    pub weather: Weather,
    /// Every block position written since the log was last drained, kept
    /// only while the world is open to the network (see `lan`).
    pub block_log: Option<Vec<(i32, i32, i32)>>,
    /// Writes of this tick's block events and block entities, held out of
    /// the log while it is sent: they go out with the next tick's.
    pub block_log_held: Vec<(i32, i32, i32)>,
    /// A state to send guests in the next block-change broadcast of its position
    /// instead of the authoritative one (`ServerLevel.sendBlockUpdated(pos, old,
    /// old, 3)` after a block entity load: the packet carries the pre-load state
    /// while the world keeps the loaded one). The hub clears each entry once it
    /// has broadcast that position.
    pub block_packet_states: FxHashMap<(i32, i32, i32), BlockStateId>,
    /// The state each position had before its first write since the hub last took it, for the
    /// projections of the players whose view of the terrain differs (`lan::terrain_view`); kept
    /// only while that hub asks for it.
    pub block_previous: Option<FxHashMap<(i32, i32, i32), u32>>,
    /// Every write since the mobs last ticked (position, old and new state, game time),
    /// for `ServerLevel.sendBlockUpdated`'s path recomputing; kept only while
    /// the mobs of this world tick (`game/mobs/creatures/mod.rs`).
    pub path_writes: Option<Vec<((i32, i32, i32), u32, u32, i64)>>,
    /// Every write since the anticheat's recorder last took them (position, old and new state,
    /// [`recorder_order`]), at most [`RECORDER_WRITES_KEPT`]; kept only while it runs
    /// (`lan::recorder`).
    pub recorder_writes: Option<Vec<((i32, i32, i32), u32, u32, u64)>>,
    /// The chunks changed in bulk (`edit_runs`) since the log was last
    /// drained, kept while `block_log` is: sent to the players whole.
    pub bulk_log: FxHashSet<(i32, i32)>,
    /// The sections whose light changed since the log was last drained, as
    /// a bit per section of each column, kept while `block_log` is
    /// (`ChunkHolder.sectionLightChanged`).
    pub light_log: Option<crate::fast_hash::FxHashMap<(i32, i32), SectionMask>>,
    /// The villager POIs of each section (`PoiManager`'s sections).
    pub pois: crate::poi_sections::PoiSections<horizon_world::poi::PoiIdentity>,
    /// Moving-piston states removed during the last tick; retained until the
    /// final block mesh is visible.
    pub moving_piston_fallback: Vec<([i32; 3], horizon_world::piston_shape::MovingPistonState)>,
    /// The moving-piston block entities of the level, by position, copied
    /// from the block ticks after each tick: collision and rendering read them.
    pub moving_pistons: Vec<([i32; 3], horizon_world::piston_shape::MovingPistonState)>,
    /// The `ShulkerBoxBlockEntity` lid state of the level, by position, copied
    /// from the block entities after each tick: the collision queries read it
    /// (`ShulkerBoxBlockEntity.getBoundingBox`), as `moving_pistons` for pistons.
    pub shulkers: FxHashMap<[i32; 3], crate::block_entity_anim::Shulker>,
}
/// See [`World::region_stamp`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RegionStamp {
    n: u8,
    items: [(i32, i32, i32, u64, u32); RegionStamp::MOST],
}
impl RegionStamp {
    /// The most sections (or missing columns) a stamp holds: a box of 16 blocks a side reaches 8.
    pub const MOST: usize = 8;
    fn push(&mut self, item: (i32, i32, i32, u64, u32)) -> Option<()> {
        *self.items.get_mut(usize::from(self.n))? = item;
        self.n += 1;
        Some(())
    }
}
#[derive(Clone, Copy, Debug, Default)]
pub struct Weather {
    pub clear_time: i32,
    pub rain_time: i32,
    pub thunder_time: i32,
    pub raining: bool,
    pub thundering: bool,
    pub rain_level: (f32, f32),
    pub thunder_level: (f32, f32),
}
impl Weather {
    /// The timers of `advanceWeatherCycle`, which run only while
    /// `advance_weather` is on.
    pub fn tick_timers(&mut self, random: &mut horizon_core::random::LegacyRandom) {
        use horizon_core::random::RandomSource;
        let mut uniform =
            |min: i32, max: i32| min + random.next_int_bound(max - min + 1).unwrap_or(0);
        if self.clear_time > 0 {
            self.clear_time -= 1;
            self.thunder_time = if self.thundering { 0 } else { 1 };
            self.rain_time = if self.raining { 0 } else { 1 };
            self.thundering = false;
            self.raining = false;
        } else {
            if self.thunder_time > 0 {
                self.thunder_time -= 1;
                if self.thunder_time == 0 {
                    self.thundering = !self.thundering;
                }
            } else if self.thundering {
                self.thunder_time = uniform(3600, 15600);
            } else {
                self.thunder_time = uniform(12000, 180000);
            }
            if self.rain_time > 0 {
                self.rain_time -= 1;
                if self.rain_time == 0 {
                    self.raining = !self.raining;
                }
            } else if self.raining {
                self.rain_time = uniform(12000, 24000);
            } else {
                self.rain_time = uniform(12000, 180000);
            }
        }
    }
    /// The rain and thunder level fade at the end of `advanceWeatherCycle`,
    /// which runs whatever `advance_weather` says, so `/weather` still shows.
    pub fn tick_levels(&mut self) {
        self.thunder_level.0 = self.thunder_level.1;
        self.thunder_level.1 =
            (self.thunder_level.1 + if self.thundering { 0.01 } else { -0.01 }).clamp(0.0, 1.0);
        self.rain_level.0 = self.rain_level.1;
        self.rain_level.1 =
            (self.rain_level.1 + if self.raining { 0.01 } else { -0.01 }).clamp(0.0, 1.0);
    }
    /// The levels at their targets at once (rain 1 while it rains, else 0, and thunder the
    /// same), both halves, so the frame shows them at any partial tick: a frozen world under
    /// `HORIZON_STILL`, which would otherwise have to run about a hundred ticks to fade them.
    pub fn settle_levels(&mut self) {
        let target = |on: bool| if on { 1.0 } else { 0.0 };
        self.rain_level = (target(self.raining), target(self.raining));
        self.thunder_level = (target(self.thundering), target(self.thundering));
    }
    /// Level.getRainLevel / getThunderLevel (thunder scales with rain).
    pub fn levels(&self, partial: f32) -> (f32, f32) {
        let rain = self.rain_level.0 + (self.rain_level.1 - self.rain_level.0) * partial;
        let thunder =
            self.thunder_level.0 + (self.thunder_level.1 - self.thunder_level.0) * partial;
        (rain, thunder * rain)
    }
    /// `ClientPacketListener.handleGameEvent`'s weather events, the player's level's or a viewed
    /// level's: START_RAINING (1), STOP_RAINING (2), RAIN_LEVEL_CHANGE (7) and
    /// THUNDER_LEVEL_CHANGE (8), with the event's `param`. Any other event is not the weather's.
    pub fn game_event(&mut self, event: u8, param: f32) {
        match event {
            1 => {
                self.raining = true;
                self.rain_level = (0.0, 0.0);
            }
            2 => {
                self.raining = false;
                self.rain_level = (1.0, 1.0);
            }
            7 => {
                self.rain_level = (param, param);
                self.raining = param > 0.0;
            }
            8 => {
                self.thunder_level = (param, param);
                self.thundering = param > 0.0;
            }
            _ => {}
        }
    }
}
impl World {
    /// Install loaded instances, retiring an existing column's block entities even
    /// when the new payload omits their positions. Initial loads need no world scan.
    pub fn load_chunk_block_entities(
        &mut self,
        chunk: (i32, i32),
        entities: Vec<(
            crate::block_entities::Pos,
            crate::chunk::block_entity::BlockEntity,
        )>,
    ) {
        if self.chunks.contains_key(&chunk) {
            let incoming: FxHashSet<_> = entities.iter().map(|(pos, _)| *pos).collect();
            self.block_entities
                .unload(|p| (p.0 >> 4, p.2 >> 4) == chunk && !incoming.contains(p));
        }
        self.block_entities.load_chunk(entities);
    }
    /// A loaded column's block entities, as fresh instances, with the attachment maps its save
    /// kept for them.
    pub fn install_chunk_block_entities(&mut self, chunk: &mut crate::chunk::Chunk) {
        let key = (chunk.x, chunk.z);
        self.load_chunk_block_entities(key, std::mem::take(&mut chunk.block_entities));
        if let Some(extras) = &chunk.saved {
            for (pos, attachments) in &extras.block_entity_attachments {
                self.block_entities
                    .restore_attachments(*pos, attachments.clone());
            }
        }
    }
    /// Drop per-column world state (`block_entities`, `block_names`, `inhabited`) for columns
    /// that have already been unloaded and persisted.
    pub fn unload_chunk_contents(&mut self, gone_chunks: &[(i32, i32)]) {
        self.block_entities.unload_chunks(gone_chunks);
        if !self.block_names.is_empty() {
            let gone: FxHashSet<(i32, i32)> = gone_chunks.iter().copied().collect();
            self.block_names
                .retain(|p, _| !gone.contains(&(p.0 >> 4, p.2 >> 4)));
        }
        for key in gone_chunks {
            self.inhabited.remove(key);
        }
    }
    /// Queue ordinary NBT; transient transfer state is never decoded from it.
    pub fn queue_entity_nbt(&mut self, key: (i32, i32), tags: Vec<horizon_core::nbt::Tag>) {
        self.loaded_entities
            .push((key, tags.into_iter().map(PendingEntity::from).collect()));
    }

    pub fn new(air: BlockStateId, seed: i64) -> Self {
        Self {
            path_type_cache: OnceLock::new(),
            static_path_type_cache: OnceLock::new(),
            infiniburn: None,
            golem_heads: None,
            shape: LevelShape::OVERWORLD,
            generator_type: None,
            chunks: Default::default(),
            client_chunk_window: None,
            random: LevelRandom::for_level(LegacyRandom::new(seed)),
            revision: 0,
            lent_revision: 0,
            health_rules: HealthRules::default(),
            air,
            fast_lava: false,
            dirty_sections: Default::default(),
            immediate_sections: Default::default(),
            ghosts: Default::default(),
            player_edit_depth: 0,
            dirty_light: Default::default(),
            seam_light: Default::default(),
            light_edits: Vec::new(),
            light_checks: Default::default(),
            loaded_entities: Vec::new(),
            entities_pending: FxHashSet::default(),
            loaded_chunks: Vec::new(),
            modified: ModifiedChunks::default(),
            attachments: Default::default(),
            water_tickets: Default::default(),
            attachment_syncs: FxHashSet::default(),
            attachment_landings: FxHashSet::default(),
            capability_generations: Default::default(),
            block_entities: Default::default(),
            carrier_fences: Default::default(),
            carrier_data_existed_at_open: false,
            chest_openers: FxHashMap::default(),
            block_names: FxHashMap::default(),
            watched: Vec::new(),
            mesh_reads_two_above: false,
            watched_writes: Vec::new(),
            inhabited: FxHashMap::default(),
            game_time: 0,
            day_time: 1000,
            end_clock: 0,
            weather: Weather::default(),
            block_log: None,
            block_log_held: Vec::new(),
            block_packet_states: FxHashMap::default(),
            block_previous: None,
            path_writes: None,
            recorder_writes: None,
            bulk_log: Default::default(),
            light_log: None,
            moving_piston_fallback: Vec::new(),
            moving_pistons: Vec::new(),
            shulkers: FxHashMap::default(),
            pois: Default::default(),
        }
    }
    /// A world for each region, holding the region's chunks and their block entities, moved out of this one, and
    /// copies of the level-wide values, for a region's ticks on a thread of its own. What the ticks change comes
    /// back with [`World::take_back`]. To a region every chunk not lent to it is not loaded.
    pub fn lend(
        &mut self,
        regions: usize,
        region_of: impl Fn((i32, i32)) -> Option<usize>,
        seeds: &[i64],
        scope: Option<&[(i32, i32)]>,
    ) -> Vec<World> {
        let chunks = self.chunks.lend(regions, &region_of, scope);
        let mut entities =
            self.block_entities
                .lend(regions, |p| region_of((p.0 >> 4, p.2 >> 4)), scope);
        let mut inhabited: Vec<FxHashMap<(i32, i32), i64>> =
            (0..regions).map(|_| FxHashMap::default()).collect();
        match scope {
            Some(keys) => {
                for &key in keys {
                    if let Some(r) = region_of(key)
                        && let Some(t) = self.inhabited.remove(&key)
                    {
                        inhabited[r].insert(key, t);
                    }
                }
            }
            None => {
                for (key, t) in self
                    .inhabited
                    .extract_if(|key, _| region_of(*key).is_some())
                {
                    if let Some(r) = region_of(key) {
                        inhabited[r].insert(key, t);
                    }
                }
            }
        }
        let mut out: Vec<World> = chunks
            .into_iter()
            .enumerate()
            .map(|(r, chunks)| {
                let mut w = self.stand_in();
                w.random = LevelRandom::for_level(LegacyRandom::new(
                    seeds.get(r).copied().unwrap_or(r as i64),
                ));
                w.lent_revision = self.revision;
                w.chunks = chunks;
                w.block_entities = std::mem::take(&mut entities[r]);
                w.inhabited = std::mem::take(&mut inhabited[r]);
                w.watched = self.watched.clone();
                w.block_log = self.block_log.as_ref().map(|_| Vec::new());
                w.path_writes = self.path_writes.as_ref().map(|_| Vec::new());
                w.light_log = self.light_log.as_ref().map(|_| FxHashMap::default());
                w
            })
            .collect();
        // A lent chunk changed since the last save is the region's to save (each region saves its own chunks): left
        // here, the server's next save found no such chunk, dropped the mark, and the change was never written.
        let changed: Vec<(usize, (i32, i32))> = self
            .modified
            .iter()
            .filter_map(|&key| {
                let r = region_of(key)?;
                out[r].chunks.contains_key(&key).then_some((r, key))
            })
            .collect();
        for (r, key) in changed {
            self.modified.remove(&key);
            out[r].modified.insert(key);
        }
        // The light still to work out in a region's chunks goes with them: edits made and columns marked since the
        // last streaming pass (a landed region's players' commands) are the region's streamer's to light.
        let mut kept = Vec::new();
        for (p, old, new) in std::mem::take(&mut self.light_edits) {
            match region_of((p.0 >> 4, p.2 >> 4)) {
                Some(r) => out[r].light_edits.push((p, old, new)),
                None => kept.push((p, old, new)),
            }
        }
        if kept.len() != self.light_edits.len() {
            self.light_checks.clear();
        }
        self.light_edits = kept;
        for key in self.dirty_light.extract_if(|key| region_of(*key).is_some()) {
            if let Some(r) = region_of(key) {
                out[r].dirty_light.insert(key);
            }
        }
        for key in self.seam_light.extract_if(|key| region_of(*key).is_some()) {
            if let Some(r) = region_of(key) {
                out[r].seam_light.insert(key);
            }
        }
        // What a region's ticks read of these, by position: copies of the region's own.
        for (&pos, &v) in &self.chest_openers {
            if let Some(r) = region_of((pos.0 >> 4, pos.2 >> 4)) {
                out[r].chest_openers.insert(pos, v);
            }
        }
        for (pos, name) in &self.block_names {
            if let Some(r) = region_of((pos.0 >> 4, pos.2 >> 4)) {
                out[r].block_names.insert(*pos, name.clone());
            }
        }
        // The block and light changes not sent yet (a command's, made on the server's thread) go with their
        // chunks: a region's thread sends its own players its chunks' changes.
        if let Some(log) = self.block_log.as_mut() {
            for p in log.extract_if(.., |p| region_of((p.0 >> 4, p.2 >> 4)).is_some()) {
                if let Some(r) = region_of((p.0 >> 4, p.2 >> 4)) {
                    out[r].block_log.get_or_insert_default().push(p);
                }
            }
        }
        for p in self
            .block_log_held
            .extract_if(.., |p| region_of((p.0 >> 4, p.2 >> 4)).is_some())
        {
            if let Some(r) = region_of((p.0 >> 4, p.2 >> 4)) {
                out[r].block_log_held.push(p);
            }
        }
        for key in self.bulk_log.extract_if(|key| region_of(*key).is_some()) {
            if let Some(r) = region_of(key) {
                out[r].bulk_log.insert(key);
            }
        }
        if let Some(log) = self.light_log.as_mut() {
            for (key, mask) in log.extract_if(|key, _| region_of(*key).is_some()) {
                if let Some(r) = region_of(key) {
                    out[r].light_log.get_or_insert_default().insert(key, mask);
                }
            }
        }
        out
    }
    /// The chunks that had an edit lit beside a missing chunk ([`World::seam_light`]) whose neighbours are all here
    /// now are lit again with their neighbours, from the blocks as they are: the light the edit sent into the chunk
    /// that was missing is there. Those still beside a gap wait.
    fn light_the_seams(&mut self) {
        let chunks = &self.chunks;
        self.seam_light.retain(|c| chunks.contains_key(c));
        let mut ready = Vec::new();
        self.seam_light.retain(|&(x, z)| {
            let whole =
                (-1..=1).all(|dz| (-1..=1).all(|dx| chunks.contains_key(&(x + dx, z + dz))));
            if whole {
                ready.push((x, z));
            }
            !whole
        });
        for (x, z) in ready {
            for dz in -1..=1 {
                for dx in -1..=1 {
                    self.dirty_light.insert((x + dx, z + dz));
                }
            }
        }
    }
    /// An empty world with this one's level-wide values (shape, time, weather, rules), to stand in its place
    /// while a region's world is in use: whatever reads the level's time or weather meanwhile reads the same.
    pub fn stand_in(&self) -> World {
        let mut w = World::new(self.air, 0);
        w.shape = self.shape;
        w.fast_lava = self.fast_lava;
        w.infiniburn.clone_from(&self.infiniburn);
        w.health_rules = self.health_rules;
        w.game_time = self.game_time;
        w.day_time = self.day_time;
        w.end_clock = self.end_clock;
        w.weather = self.weather;
        w.revision = self.revision;
        w
    }
    /// A region's world from [`World::lend`] back in this one: its chunks and block entities, and what its
    /// ticks logged (sections to remesh, light to redo, writes), after this world's own.
    pub fn take_back(&mut self, region: World) {
        let World {
            chunks,
            revision,
            lent_revision,
            dirty_sections,
            dirty_light,
            seam_light,
            light_edits,
            modified,
            block_entities,
            chest_openers,
            block_names,
            watched_writes,
            inhabited,
            block_log,
            block_log_held,
            path_writes,
            bulk_log,
            light_log,
            attachment_syncs,
            attachment_landings,
            ..
        } = region;
        // Each region counted its own writes from the same start: the total adds them, so no region's writes hide
        // behind another's (a cache keyed on the count sees every landing that changed something).
        let wrote = revision.wrapping_sub(lent_revision);
        let changed = wrote > 0 || !modified.is_empty() || !dirty_light.is_empty();
        self.revision = self
            .revision
            .wrapping_add(if changed { wrote.max(1) } else { 0 });
        // The region's maps replace the server's copies for its chunks: a chest closed or a container name
        // dropped by the region's ticks must not stay on the server (an "open" chest forever, a name that passes
        // to the next block placed there).
        let lent: &FxHashMap<_, _> = &chunks; // Skip alias lookup.
        let in_region = |p: &(i32, i32, i32)| lent.contains_key(&(p.0 >> 4, p.2 >> 4));
        self.chest_openers.retain(|p, _| !in_region(p));
        self.block_names.retain(|p, _| !in_region(p));
        self.chunks.take_back(chunks);
        self.block_entities.take_back(block_entities);
        for ((x, z), mask) in dirty_sections.columns() {
            self.dirty_sections.insert_column_mask((x, z), mask);
        }
        self.dirty_light.extend(dirty_light);
        self.seam_light.extend(seam_light);
        self.light_the_seams();
        self.light_edits.extend(light_edits);
        self.modified.extend(modified.iter().copied());
        self.chest_openers.extend(chest_openers);
        self.block_names.extend(block_names);
        self.watched_writes.extend(watched_writes);
        self.inhabited.extend(inhabited);
        self.block_log_held.extend(block_log_held);
        self.bulk_log.extend(bulk_log);
        self.attachment_syncs.extend(attachment_syncs);
        self.attachment_landings.extend(attachment_landings);
        if let (Some(all), Some(log)) = (self.block_log.as_mut(), block_log) {
            all.extend(log);
        }
        if let (Some(all), Some(log)) = (self.path_writes.as_mut(), path_writes) {
            all.extend(log);
        }
        if let (Some(all), Some(log)) = (self.light_log.as_mut(), light_log) {
            for (key, mask) in log {
                *all.entry(key).or_default() |= mask;
            }
        }
    }
    /// A controlled blockstate scene for the native scene probes: material
    /// layers, a stepped pyramid and the model gallery. Not generated terrain.
    pub fn test_scene(
        assets: &crate::assets::Assets,
        render: &crate::assets::RenderAssets,
        radius: i32,
    ) -> crate::Result<Self> {
        let air = assets
            .registry
            .default_state("minecraft:air")
            .ok_or("missing air state")?;
        let mut world = Self::new(air, 0);
        for cz in -radius..=radius {
            for cx in -radius..=radius {
                world
                    .chunks
                    .insert((cx, cz), Arc::new(Chunk::empty(cx, cz)));
                for z in 0..16 {
                    for x in 0..16 {
                        for y in 0..4 {
                            let layer = match y {
                                0 => 0,
                                1 | 2 => 1,
                                _ if (cx + cz) & 1 == 0 => 2,
                                _ => 3,
                            };
                            world.set(
                                cx * 16 + x,
                                y,
                                cz * 16 + z,
                                assets.material_states[layer],
                            )?;
                        }
                    }
                }
            }
        }
        for y in 4..11 {
            for z in -10_i32..=10 {
                for x in -10_i32..=10 {
                    if x.abs().max(z.abs()) <= 10 - (y - 4) {
                        world.set(
                            x,
                            y,
                            z,
                            assets.material_states[if y & 1 == 0 { 4 } else { 5 }],
                        )?;
                    }
                }
            }
        }
        for (position, state) in &render.model_placements {
            world.set(position.x, position.y, position.z, *state)?;
        }
        world.revision = 0;
        Ok(world)
    }
    /// The column the level's chunks hold.
    pub fn layout(&self) -> ColumnLayout {
        self.shape.column()
    }
    /// The lowest block Y the level's chunks hold.
    pub fn bottom_y(&self) -> i32 {
        self.layout().min_y()
    }
    /// `Entity.checkBelowWorld`'s floor, `Level.getMinY() - 64`: the level's own
    /// lowest Y (0 in the Nether and the End), not the chunks' widened column.
    /// An entity below it is out of the world.
    pub fn below_world_y(&self) -> f64 {
        f64::from(self.shape.min_y - 64)
    }
    /// The biome table index of the noise cell at a block (`ChunkAccess.getNoiseBiome`): a
    /// cell above or below the level reads its top or bottom cells, not the cells the chunks'
    /// widened column holds there (vanilla's Nether and End save none, and read back they
    /// hold the table's first biome). `None` where the chunk isn't loaded.
    #[inline]
    pub fn noise_biome(&self, x: i32, y: i32, z: i32) -> Option<u16> {
        let y = y.clamp(self.shape.min_y, self.shape.max_y() - 1);
        Some(self.visible_chunk(x >> 4, z >> 4)?.biome(x, y, z))
    }
    /// A block in one of the eight noise cells `BiomeManager.getBiome`'s zoom picks from for
    /// this block, when all eight hold the same biome: the biome there is then the zoom's
    /// answer whichever cell it picks. `None` where they differ or a chunk isn't loaded.
    pub fn agreed_zoom_cell(&self, x: i32, y: i32, z: i32) -> Option<[i32; 3]> {
        let base = [x, y, z].map(|v| v.wrapping_sub(2) >> 2);
        // Each cell's block on both sides of an axis, as `noise_biome` is asked for it.
        let [xs, ys, zs] = base.map(|q| [q << 2, q.wrapping_add(1) << 2]);
        let ys = ys.map(|y| y.clamp(self.shape.min_y, self.shape.max_y() - 1));
        let cell = Some(base.map(|q| q << 2));
        // Most often each section reached holds one biome, and one look at each
        // answers for its cells.
        let mut first = None;
        let [cxs, czs] = [xs, zs].map(|pair| pair.map(|v| v >> 4));
        'sections: {
            for (i, &cx) in cxs.iter().enumerate() {
                for (k, &cz) in czs.iter().enumerate() {
                    if (i == 1 && cx == cxs[0]) || (k == 1 && cz == czs[0]) {
                        continue;
                    }
                    let chunk = self.visible_chunk(cx, cz)?;
                    let (low, biome) = chunk.section_single_biome(ys[0]);
                    let Some(biome) = biome else { break 'sections };
                    if *first.get_or_insert(biome) != biome {
                        return None;
                    }
                    let (high, biome) = chunk.section_single_biome(ys[1]);
                    if high != low {
                        let Some(biome) = biome else { break 'sections };
                        if first != Some(biome) {
                            return None;
                        }
                    }
                }
            }
            return cell;
        }
        // A section with several biomes: read the eight cells themselves.
        let mut first = None;
        for x in xs {
            for z in zs {
                let chunk = self.visible_chunk(x >> 4, z >> 4)?;
                for y in ys {
                    let biome = chunk.biome(x, y, z);
                    if *first.get_or_insert(biome) != biome {
                        return None;
                    }
                }
            }
        }
        cell
    }
    /// One above the highest block Y the level's chunks hold.
    pub fn top_y(&self) -> i32 {
        self.layout().max_y()
    }
    /// Writes the stored state at a resident position and nothing else: no remesh, relight,
    /// block log, path notification or watched write, and no block entity change. The composed
    /// path cache follows the stored blocks through tentative writes and rollbacks. False
    /// outside the resident chunks or the world's height.
    pub fn set_stored(&mut self, x: i32, y: i32, z: i32, state: BlockStateId) -> bool {
        let (x, z) = self.stored_column(x, z);
        let Some(previous) = self
            .chunks
            .mutate_chunk((x >> 4, z >> 4), |chunk| {
                chunk.section_index(y)?;
                Some(Arc::make_mut(chunk).set(x & 15, y, z & 15, state.0))
            })
            .flatten()
        else {
            return false;
        };
        if previous != state.0 {
            self.invalidate_static_path_types(horizon_core::position::BlockPos::new(x, y, z));
        }
        // Players move against the stored blocks, so the anticheat's recorder hears it; the
        // commit's `set` then finds the state already there and adds nothing.
        if previous != state.0
            && let Some(writes) = &mut self.recorder_writes
            && writes.len() < RECORDER_WRITES_KEPT
        {
            writes.push(((x, y, z), previous, state.0, recorder_order()));
        }
        true
    }
    /// Enter a local player block-edit scope so writes mark `immediate_sections`.
    pub fn begin_player_edit(&mut self) {
        self.player_edit_depth = self.player_edit_depth.saturating_add(1);
    }
    /// Leave a local player block-edit scope.
    pub fn end_player_edit(&mut self) {
        self.player_edit_depth = self.player_edit_depth.saturating_sub(1);
    }
    /// Dirty sections whose center is strictly within `max_dist_sq` of `camera_block` (vanilla
    /// `PrioritizeChunkUpdates.NEARBY`, 768.0 squared blocks), nearest first, at most `limit`.
    /// Returned apart from `immediate_sections` so the player's own edits are never budgeted.
    pub fn nearby_dirty_sections(
        &self,
        camera_block: [i32; 3],
        max_dist_sq: f64,
        limit: usize,
    ) -> Vec<(i32, i32, i32)> {
        let bottom_y = self.bottom_y();
        let (cx0, cy0, cz0) = (
            f64::from(camera_block[0]),
            f64::from(camera_block[1]),
            f64::from(camera_block[2]),
        );
        // Only the columns whose centre can be within reach, not every dirty column loaded.
        let reach = max_dist_sq.sqrt();
        let columns = |c0: f64| {
            ((c0 - 8.0 - reach) / 16.0).ceil() as i32..=((c0 - 8.0 + reach) / 16.0).floor() as i32
        };
        let mut nearby = Vec::new();
        for (cx, cz) in columns(cx0).flat_map(|cx| columns(cz0).map(move |cz| (cx, cz))) {
            let sections = self.dirty_sections.column(cx, cz);
            if sections.is_empty() {
                continue;
            }
            let sx = f64::from(cx * 16 + 8) - cx0;
            let sz = f64::from(cz * 16 + 8) - cz0;
            let horiz = sx * sx + sz * sz;
            if horiz >= max_dist_sq {
                continue;
            }
            for sy in sections.iter().map(|s| s as i32) {
                let sy_d = f64::from(bottom_y + sy * 16 + 8) - cy0;
                let dist_sq = horiz + sy_d * sy_d;
                if dist_sq < max_dist_sq {
                    nearby.push((dist_sq, (cx, sy, cz)));
                }
            }
        }
        // Hash order differs run to run; the key breaks distance ties deterministically.
        nearby.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
        nearby.truncate(limit);
        nearby.into_iter().map(|(_, key)| key).collect()
    }
    /// Give this world its level's chunk alias (`horizon_core::chunk_alias`): chunks, block
    /// entities and the extras kept beside them are then stored once and found from any alias.
    /// Set on a new world, before any chunk arrives.
    pub fn set_alias(&mut self, alias: LevelAlias) {
        self.block_entities.set_alias(alias.clone());
        self.chunks.set_alias(alias);
    }
    /// The stored block column block column (`x`, `z`) names: itself, without an alias.
    #[inline(always)]
    pub fn stored_column(&self, x: i32, z: i32) -> (i32, i32) {
        self.chunks.alias().block(x, z)
    }
    /// Resident storage write; marks the touched sections (and neighbours on
    /// section borders) for remeshing and the surrounding chunks for relighting.
    /// Neighbour updates, drops and block entities belong to the gameplay layer.
    pub fn set(&mut self, x: i32, y: i32, z: i32, state: BlockStateId) -> crate::Result<()> {
        self.set_with_notification(x, y, z, state, true)
    }
    /// Marks every resident section that could read a changed block entity at (`x`, `y`, `z`)
    /// for remeshing. A mesh job snapshots the model data of the 3x3 columns around its own
    /// column at all heights, so every resident section of those columns remeshes. Nothing
    /// outside the resident columns or the world's height is marked.
    pub fn mark_block_dirty(&mut self, x: i32, y: i32, z: i32) {
        let (x, z) = self.stored_column(x, z);
        let Some(chunk) = self.chunks.get_chunk(x >> 4, z >> 4) else {
            return;
        };
        if chunk.section_index(y).is_none() {
            return;
        }
        let record_immediate = self.player_edit_depth > 0;
        for dz in -1..=1 {
            for dx in -1..=1 {
                let (cx, cz) = ((x >> 4) + dx, (z >> 4) + dz);
                let Some(chunk) = self.chunks.get_chunk(cx, cz) else {
                    continue;
                };
                let mask = SectionMask::below(chunk.sections.len());
                self.dirty_sections.insert_column_mask((cx, cz), mask);
                if record_immediate {
                    self.immediate_sections.insert_column_mask((cx, cz), mask);
                }
            }
        }
    }
    /// Queues the sections that draw the block at a stored position, or read it to draw theirs.
    pub(crate) fn mark_drawn_dirty(&mut self, x: i32, y: i32, z: i32) {
        if let Some(chunk) = self.chunks.get_chunk(x >> 4, z >> 4) {
            let (min_y, sections) = (chunk.min_y(), chunk.sections.len() as i32);
            self.mark_sections_dirty(x, y, z, min_y, sections);
        }
    }
    fn mark_sections_dirty(&mut self, x: i32, y: i32, z: i32, min_y: i32, sections: i32) {
        // The mesher reads a 3x3x3 neighbourhood for AO, so a write marks
        // the sections it can reach: this section, the one above/below
        // only on a section face, and a neighbour column only on a chunk
        // border (the diagonal only where both borders meet). Some connected
        // textures also read two above, reaching the section below from Y 1.
        let sy = (y - min_y) >> 4;
        let local_y = y & 15;
        let record_immediate = self.player_edit_depth > 0;
        // A neighbour across an aliased edge is marked at its stored chunk, where its mesh is.
        let alias = self.chunks.alias().clone();
        let below = i32::from(self.mesh_reads_two_above);
        let mark = |dirty: &mut DirtySections, immediate: &mut DirtySections, bx: i32, bz: i32| {
            let (bx, bz) = alias.block(bx, bz);
            let mut insert = |section: (i32, i32, i32)| {
                dirty.insert(section);
                if record_immediate {
                    immediate.insert(section);
                }
            };
            insert((bx >> 4, sy, bz >> 4));
            if local_y <= below && sy > 0 {
                insert((bx >> 4, sy - 1, bz >> 4));
            }
            if local_y == 15 && sy + 1 < sections {
                insert((bx >> 4, sy + 1, bz >> 4));
            }
        };
        let (bx, bz) = (x & 15, z & 15);
        mark(&mut self.dirty_sections, &mut self.immediate_sections, x, z);
        if bx == 0 {
            mark(
                &mut self.dirty_sections,
                &mut self.immediate_sections,
                x - 1,
                z,
            );
        } else if bx == 15 {
            mark(
                &mut self.dirty_sections,
                &mut self.immediate_sections,
                x + 1,
                z,
            );
        }
        if bz == 0 {
            mark(
                &mut self.dirty_sections,
                &mut self.immediate_sections,
                x,
                z - 1,
            );
        } else if bz == 15 {
            mark(
                &mut self.dirty_sections,
                &mut self.immediate_sections,
                x,
                z + 1,
            );
        }
        if (bx == 0 || bx == 15) && (bz == 0 || bz == 15) {
            mark(
                &mut self.dirty_sections,
                &mut self.immediate_sections,
                if bx == 0 { x - 1 } else { x + 1 },
                if bz == 0 { z - 1 } else { z + 1 },
            );
        }
    }
    /// Store a state while controlling whether the change enters the client block log.
    pub fn set_with_notification(
        &mut self,
        x: i32,
        y: i32,
        z: i32,
        state: BlockStateId,
        notify: bool,
    ) -> crate::Result<()> {
        if !self.in_client_window(x >> 4, z >> 4) {
            return Err("write outside resident chunks".into());
        }
        // An aliased position's write lands, and is logged, at the stored one.
        let (x, z) = self.stored_column(x, z);
        let Some(write) = self.chunks.mutate_chunk((x >> 4, z >> 4), |chunk| {
            let min_y = chunk.min_y();
            let sections = chunk.sections.len() as i32;
            if chunk.section_index(y).is_none() {
                return Err("write outside world height");
            }
            let lit = chunk.lit;
            let previous = Arc::make_mut(chunk).set(x & 15, y, z & 15, state.0);
            Ok((min_y, sections, lit, previous))
        }) else {
            return Err("write outside resident chunks".into());
        };
        let (min_y, sections, lit, previous) = write?;
        if previous != state.0 {
            // The composed walk type reads neighbours even for non-notifying writes.
            self.invalidate_static_path_types(horizon_core::position::BlockPos::new(x, y, z));
            self.block_entities
                .state_changed((x, y, z), previous, state.0);
            let watches = |id: u32| self.watched.get(id as usize).copied().unwrap_or(false);
            if watches(previous) || watches(state.0) {
                self.watched_writes.push(((x, y, z), previous, state.0));
            }
            self.revision = self.revision.wrapping_add(1);
            if let Some(states) = &mut self.block_previous {
                states.entry((x, y, z)).or_insert(previous);
            }
            if notify && let Some(log) = &mut self.block_log {
                log.push((x, y, z));
            }
            if let Some(writes) = &mut self.path_writes {
                writes.push(((x, y, z), previous, state.0, self.game_time));
            }
            if let Some(writes) = &mut self.recorder_writes
                && writes.len() < RECORDER_WRITES_KEPT
            {
                writes.push(((x, y, z), previous, state.0, recorder_order()));
            }
            self.mark_dirty((x >> 4, z >> 4));
            self.mark_sections_dirty(x, y, z, min_y, sections);
            if lit {
                self.light_edits.push(((x, y, z), previous, state.0));
            } else {
                // A neighbour across an aliased edge relights at its stored chunk.
                let alias = self.chunks.alias().clone();
                for dz in -1..=1 {
                    for dx in -1..=1 {
                        self.dirty_light
                            .insert(alias.chunk((x >> 4) + dx, (z >> 4) + dz));
                    }
                }
            }
        }
        Ok(())
    }
    /// ClientChunkCache.Storage.inRange on the live client's current window.
    #[inline]
    fn in_client_window(&self, x: i32, z: i32) -> bool {
        self.client_chunk_window
            .is_none_or(|((cx, cz), radius)| x.abs_diff(cx) <= radius && z.abs_diff(cz) <= radius)
    }

    /// ClientChunkCache.getChunk: the ring may still own a column that
    /// gameplay cannot read. Slot management uses the resident map directly.
    #[inline]
    pub fn visible_chunk(&self, x: i32, z: i32) -> Option<&Chunk> {
        if !self.in_client_window(x, z) {
            return None;
        }
        self.chunks.get_chunk(x, z)
    }

    /// `getHeight(Heightmap.Types.WORLD_SURFACE, x, z)`: one above the highest
    /// block that isn't `air`, or the column's minimum Y (also where the chunk
    /// isn't loaded).
    #[inline]
    pub fn world_surface(&self, x: i32, z: i32, air: impl Fn(BlockStateId) -> bool) -> i32 {
        let bottom = self.layout().min_y();
        self.visible_chunk(x >> 4, z >> 4).map_or(bottom, |chunk| {
            chunk.world_surface(x, z, |v| air(BlockStateId(v)))
        })
    }
    /// `getHeight(Heightmap.Types.MOTION_BLOCKING, x, z)`: one above the
    /// highest block where `blocks` (motion blocking or holding a fluid),
    /// or the column's minimum Y (also where the chunk isn't loaded).
    #[inline]
    pub fn motion_blocking(&self, x: i32, z: i32, blocks: impl Fn(BlockStateId) -> bool) -> i32 {
        let bottom = self.layout().min_y();
        self.visible_chunk(x >> 4, z >> 4).map_or(bottom, |chunk| {
            chunk.motion_blocking(x & 15, z & 15, |v| blocks(BlockStateId(v)))
        })
    }
    #[inline(always)]
    pub fn block(&self, x: i32, y: i32, z: i32) -> BlockStateId {
        match self.visible_chunk(x >> 4, z >> 4) {
            Some(chunk) => chunk.block(x & 15, y, z & 15),
            None => self.air,
        }
    }
    /// The owning chunk's state for an existing block entity, even when
    /// its slot is outside the gameplay window. Ordinary queries use `block`.
    pub fn resident_block(&self, x: i32, y: i32, z: i32) -> Option<BlockStateId> {
        Some(
            self.chunks
                .get_chunk(x >> 4, z >> 4)?
                .block(x & 15, y, z & 15),
        )
    }
    /// The state a block-change broadcast sends for `pos`: the packet override
    /// ([`World::block_packet_states`]) when one is pending, else the authoritative one.
    pub fn packet_block(&self, pos: (i32, i32, i32)) -> BlockStateId {
        self.block_packet_states
            .get(&pos)
            .copied()
            .unwrap_or_else(|| self.block(pos.0, pos.1, pos.2))
    }
    /// The six cardinal neighbours of `(x, y, z)` in [`horizon_core::geometry::Direction::ALL`]
    /// order (`Down, Up, North, South, West, East`). Interior cells resolve with a single chunk
    /// and section lookup (and an instant uniform-section fast path).
    #[inline]
    pub fn cardinal_blocks(&self, x: i32, y: i32, z: i32) -> [BlockStateId; 6] {
        let lx = x & 15;
        let lz = z & 15;
        if (1..=14).contains(&lx) && (1..=14).contains(&lz) {
            let Some(chunk) = self.visible_chunk(x >> 4, z >> 4) else {
                return [self.air; 6];
            };
            let rel_y = y.wrapping_sub(chunk.min_y());
            let ly = rel_y & 15;
            if (1..=14).contains(&ly) && (chunk.min_y() & 15) == 0 {
                let s = (rel_y as u32 >> 4) as usize;
                return match chunk.sections.get(s) {
                    Some(section) if section.blocks.bits() == 0 => {
                        [BlockStateId(section.get(0)); 6]
                    }
                    Some(section) => {
                        let base = (ly << 8 | lz << 4 | lx) as usize;
                        [
                            BlockStateId(section.get(base - 256)),
                            BlockStateId(section.get(base + 256)),
                            BlockStateId(section.get(base - 16)),
                            BlockStateId(section.get(base + 16)),
                            BlockStateId(section.get(base - 1)),
                            BlockStateId(section.get(base + 1)),
                        ]
                    }
                    None => [BlockStateId(0); 6],
                };
            }
            return [
                chunk.block(lx, y - 1, lz),
                chunk.block(lx, y + 1, lz),
                chunk.block(lx, y, lz - 1),
                chunk.block(lx, y, lz + 1),
                chunk.block(lx - 1, y, lz),
                chunk.block(lx + 1, y, lz),
            ];
        }
        [
            self.block(x, y - 1, z),
            self.block(x, y + 1, z),
            self.block(x, y, z - 1),
            self.block(x, y, z + 1),
            self.block(x - 1, y, z),
            self.block(x + 1, y, z),
        ]
    }
    /// What a reader that looked at the blocks of the box `lo..=hi` (block coordinates) keeps to
    /// know later that none of them was written: the identity and write count of each block
    /// container the box reaches, and which chunk columns it found missing. `None` when the box
    /// reaches more than [`RegionStamp::MOST`] sections. Equal stamps mean the same containers
    /// with the same entries, so every read of the box answers as it did.
    pub fn region_stamp(&self, lo: [i32; 3], hi: [i32; 3]) -> Option<RegionStamp> {
        let mut stamp = RegionStamp {
            n: 0,
            items: [(0, 0, 0, 0, 0); RegionStamp::MOST],
        };
        for cx in lo[0] >> 4..=hi[0] >> 4 {
            for cz in lo[2] >> 4..=hi[2] >> 4 {
                let Some(chunk) = self.visible_chunk(cx, cz) else {
                    stamp.push((cx, cz, i32::MIN, 0, 0))?;
                    continue;
                };
                for sy in lo[1] >> 4..=hi[1] >> 4 {
                    if let Some(s) = chunk.section_index(sy << 4) {
                        let (uid, edits) = chunk.sections[s].blocks.stamp();
                        stamp.push((cx, cz, s as i32, uid, edits))?;
                    }
                }
            }
        }
        Some(stamp)
    }
    /// [`Self::region_stamp`] for a box of any size, without a stamp to keep: `visit` gets the identity and
    /// write count of every block container the box `lo..=hi` reaches, in a fixed order (chunk x, chunk z, then
    /// the sections upward), and None in the place of a section of a missing column or of a height outside the
    /// sections. A reader keeps what it was given and compares at its next visit: the same answers in the same
    /// order mean every read of the box answers as it did. Stops when `visit` returns false; whether it ran to
    /// the end.
    pub fn section_stamps(
        &self,
        lo: [i32; 3],
        hi: [i32; 3],
        mut visit: impl FnMut(Option<(u64, u32)>) -> bool,
    ) -> bool {
        for cx in lo[0] >> 4..=hi[0] >> 4 {
            for cz in lo[2] >> 4..=hi[2] >> 4 {
                let chunk = self.visible_chunk(cx, cz);
                for sy in lo[1] >> 4..=hi[1] >> 4 {
                    let stamp = chunk.and_then(|chunk| {
                        Some(chunk.sections[chunk.section_index(sy << 4)?].blocks.stamp())
                    });
                    if !visit(stamp) {
                        return false;
                    }
                }
            }
        }
        true
    }
    /// Whether a block of the box `lo..=hi` may match, from the palettes of
    /// the sections it reaches (a palette of the whole registry may hold
    /// anything): `false` means [`Self::block`] matches in none of its cells,
    /// so a scan over them can stop before reading one.
    pub fn may_hold(
        &self,
        lo: [i32; 3],
        hi: [i32; 3],
        mut matches: impl FnMut(BlockStateId) -> bool,
    ) -> bool {
        let layout = self.layout();
        let (bottom, top) = (layout.min_y(), layout.max_y() - 1);
        // Heights outside the sections read as state 0.
        if (lo[1] < bottom || hi[1] > top) && matches(BlockStateId(0)) {
            return true;
        }
        let sections = (i64::from(lo[1].max(bottom)) - i64::from(bottom)) >> 4
            ..=(i64::from(hi[1].min(top)) - i64::from(bottom)) >> 4;
        for cx in lo[0] >> 4..=hi[0] >> 4 {
            for cz in lo[2] >> 4..=hi[2] >> 4 {
                let Some(chunk) = self.visible_chunk(cx, cz) else {
                    if matches(self.air) {
                        return true;
                    }
                    continue;
                };
                for s in sections.clone() {
                    let blocks = &chunk.sections[s as usize].blocks;
                    if blocks.is_global() || blocks.maybe_has(|v| matches(BlockStateId(v))) {
                        return true;
                    }
                }
            }
        }
        false
    }
    /// [`Self::may_hold`] as bits: the OR of what `section` answers for the block
    /// container of each section the box `lo..=hi` reaches, and of what `state`
    /// answers for a state the box reads outside every section (air in a missing
    /// column, state 0 above and below the sections). A bit the answer lacks is
    /// in none of the box's cells, when `section` sets every bit of a state its
    /// palette may hold. Stops early once every bit is set.
    pub fn palette_bits(
        &self,
        lo: [i32; 3],
        hi: [i32; 3],
        mut section: impl FnMut(&horizon_core::paletted::PalettedContainer) -> u16,
        mut state: impl FnMut(BlockStateId) -> u16,
    ) -> u16 {
        let layout = self.layout();
        let (bottom, top) = (layout.min_y(), layout.max_y() - 1);
        let mut bits = 0;
        // Heights outside the sections read as state 0.
        if lo[1] < bottom || hi[1] > top {
            bits |= state(BlockStateId(0));
        }
        let sections = (lo[1].max(bottom) - bottom) >> 4..=(hi[1].min(top) - bottom) >> 4;
        for cx in lo[0] >> 4..=hi[0] >> 4 {
            for cz in lo[2] >> 4..=hi[2] >> 4 {
                if bits == u16::MAX {
                    return bits;
                }
                let Some(chunk) = self.visible_chunk(cx, cz) else {
                    bits |= state(self.air);
                    continue;
                };
                for s in sections.clone() {
                    bits |= section(&chunk.sections[s as usize].blocks);
                }
            }
        }
        bits
    }
    /// The block entities to tick this tick, in order (`BlockEntities::tickers`).
    pub fn block_entity_tickers(
        &mut self,
    ) -> std::sync::Arc<Vec<(crate::block_entities::Pos, u32)>> {
        let (chunks, air) = (&self.chunks, self.air);
        self.block_entities.tickers(|(x, y, z)| {
            chunks
                .get_chunk(x >> 4, z >> 4)
                .map_or(air, |chunk| chunk.block(x & 15, y, z & 15))
                .0
        })
    }
    /// Awake subset of [`Self::block_entity_tickers`], cached until tickers or sleep set changes.
    pub fn awake_block_entity_tickers(
        &mut self,
    ) -> std::sync::Arc<Vec<(crate::block_entities::Pos, u32, u64)>> {
        let (chunks, air) = (&self.chunks, self.air);
        self.block_entities.awake_tickers(|(x, y, z)| {
            chunks
                .get_chunk(x >> 4, z >> 4)
                .map_or(air, |chunk| chunk.block(x & 15, y, z & 15))
                .0
        })
    }
    #[inline(always)]
    pub fn light(&self, x: i32, y: i32, z: i32) -> u8 {
        match self.chunks.get_chunk(x >> 4, z >> 4) {
            Some(chunk) => chunk.light(x & 15, y, z & 15),
            None => 0xF0,
        }
    }
    #[inline(always)]
    pub fn is_air(&self, state: BlockStateId) -> bool {
        state == self.air
    }
    #[inline(always)]
    pub fn loaded(&self, x: i32, z: i32) -> bool {
        self.visible_chunk(x >> 4, z >> 4).is_some()
    }
    /// `SectionStorage.setDirty`: mark the chunk column dirty for the next
    /// save when its data is loaded; with no data loaded for the position
    /// the mark is dropped with vanilla's warning instead of queued.
    pub fn mark_dirty(&mut self, key: (i32, i32)) {
        if self.chunks.contains_key(&key) {
            self.modified.insert(key);
        } else {
            log::warn!("No data for position: chunk ({}, {})", key.0, key.1);
        }
    }
    /// Takes chunk `key` out of the level as it unloads, with the capability generations its
    /// positions held.
    pub fn unload_chunk(&mut self, key: (i32, i32)) -> Option<Arc<Chunk>> {
        self.capability_generations.unload_chunk(key);
        self.chunks.remove(&key)
    }
    /// `Level.isLoaded`: `y` is inside the build height and the chunk of `(x, z)` is loaded.
    /// Never loads a chunk.
    #[inline(always)]
    pub fn is_loaded_at(&self, x: i32, y: i32, z: i32) -> bool {
        self.shape.contains_y(y) && self.loaded(x, z)
    }
    /// Persisted container capacity override; absence preserves vanilla capacity.
    pub fn container_stack_limit(&self, key: (i32, i32, i32)) -> Option<u32> {
        let key = self.block_entities.stored(key);
        self.chunks
            .get_chunk(key.0 >> 4, key.2 >> 4)
            .and_then(|c| c.container_stack_limits.get(&key).copied())
    }
    /// Store with the authoritative saved block entity fields.
    pub fn set_container_stack_limit(&mut self, key: (i32, i32, i32), limit: u32) {
        let key = self.block_entities.stored(key);
        use horizon_core::nbt::{Compound, Tag};
        self.with_chunk_extras(key, |extras| {
            if !extras.block_entity_sources.iter().any(|(p, _)| *p == key) {
                extras
                    .block_entity_sources
                    .push((key, Tag::Compound(Compound::new())));
            }
            if let Some((_, Tag::Compound(tag))) = extras
                .block_entity_sources
                .iter_mut()
                .find(|(p, _)| *p == key)
            {
                tag.insert("horizon:stack_limit".into(), Tag::Int(limit as i32));
            }
        });
    }
    /// `LockCode`: the `lock` a container block entity refuses to open
    /// without, as the tag it was loaded or set with carries it (Horizon's
    /// model holds no field for it).
    pub fn block_lock(&self, key: (i32, i32, i32)) -> Option<&horizon_core::nbt::Tag> {
        let key = self.block_entities.stored(key);
        self.chunks
            .get_chunk(key.0 >> 4, key.2 >> 4)?
            .saved
            .as_ref()?
            .block_entity_sources
            .iter()
            .find(|(p, _)| *p == key)?
            .1
            .get("lock")
    }
    /// The table the container at `key` has yet to roll, whichever alias names it.
    pub fn pending_loot(
        &self,
        key: (i32, i32, i32),
    ) -> Option<&crate::chunk::PendingContainerLoot> {
        let key = self.block_entities.stored(key);
        let chunk = self.chunks.get_chunk(key.0 >> 4, key.2 >> 4)?;
        chunk.saved.as_ref()?.pending_loot.get(&key)
    }
    /// The tag a modelled block entity was loaded or set with: the fields
    /// Horizon keeps outside its model (`components`, `lock`, a container's
    /// name) survive on it for a save or a loot roll.
    /// The custom name of the container at `key`, whichever alias names it.
    pub fn block_name(&self, key: (i32, i32, i32)) -> Option<&horizon_core::nbt::Tag> {
        self.block_names.get(&self.block_entities.stored(key))
    }
    /// Sets or clears the custom name of the container at `key` (at its stored position).
    /// Whether it changed.
    pub fn set_block_name(
        &mut self,
        key: (i32, i32, i32),
        name: Option<horizon_core::nbt::Tag>,
    ) -> bool {
        let key = self.block_entities.stored(key);
        if self.block_names.get(&key) == name.as_ref() {
            return false;
        }
        match name {
            Some(name) => self.block_names.insert(key, name),
            None => self.block_names.remove(&key),
        };
        true
    }
    pub fn block_entity_source(&self, key: (i32, i32, i32)) -> Option<&horizon_core::nbt::Tag> {
        let key = self.block_entities.stored(key);
        self.chunks
            .get(&(key.0 >> 4, key.2 >> 4))?
            .saved
            .as_ref()?
            .block_entity_sources
            .iter()
            .find(|(p, _)| *p == key)
            .map(|(_, tag)| tag)
    }
    /// Updates a container's lock without changing its stored components.
    pub fn set_block_lock(&mut self, key: (i32, i32, i32), tag: &horizon_core::nbt::Tag) {
        let key = self.block_entities.stored(key);
        self.update_block_entity_metadata(key, tag, false);
    }

    /// `BlockEntity.loadWithComponents`: keep the explicit map beside the model.
    /// An absent or empty map clears the previous one.
    pub fn set_block_entity_metadata(
        &mut self,
        key: (i32, i32, i32),
        tag: &horizon_core::nbt::Tag,
    ) -> bool {
        let key = self.block_entities.stored(key);
        self.update_block_entity_metadata(key, tag, true)
    }

    fn update_block_entity_metadata(
        &mut self,
        key: (i32, i32, i32),
        tag: &horizon_core::nbt::Tag,
        load_components: bool,
    ) -> bool {
        use horizon_core::nbt::Tag;
        let lock = tag
            .get("lock")
            .filter(|lock| matches!(lock, Tag::Compound(_)));
        let components = tag
            .get("components")
            .filter(|map| matches!(map, Tag::Compound(map) if !map.is_empty()));
        let source = self.block_entity_source(key);
        let lock_changed = source.and_then(|tag| tag.get("lock")) != lock;
        let components_changed = load_components
            && source
                .and_then(|tag| tag.get("components"))
                .filter(|map| matches!(map, Tag::Compound(map) if !map.is_empty()))
                != components;
        if !lock_changed && !components_changed {
            return false;
        }
        self.with_chunk_extras(key, |extras| {
            let at = extras
                .block_entity_sources
                .iter()
                .position(|(p, _)| *p == key);
            if let Some(i) = at {
                if let Tag::Compound(source) = &mut extras.block_entity_sources[i].1 {
                    for (field, value, changed) in [
                        ("lock", lock, lock_changed),
                        ("components", components, components_changed),
                    ] {
                        if changed {
                            match value {
                                Some(value) => {
                                    source.insert(field.into(), value.clone());
                                }
                                None => {
                                    source.remove(&field.into());
                                }
                            }
                        }
                    }
                    // A runtime stack-limit override may have created a source
                    // record with no type or position yet.
                    for field in ["id", "x", "y", "z"] {
                        if let Some(value) = tag.get(field) {
                            source.entry(field.into()).or_insert_with(|| value.clone());
                        }
                    }
                }
            } else {
                let mut source = tag.clone();
                if let Tag::Compound(map) = &mut source {
                    crate::chunk::PendingContainerLoot::clear_tags(map);
                }
                extras.block_entity_sources.push((key, source));
            }
        });
        true
    }
    /// The fields Horizon keeps beside a block entity's model, for a journal: the tag it was
    /// loaded or set with (its `lock`) and its pending loot metadata.
    pub fn block_entity_extras(&self, key: (i32, i32, i32)) -> BlockEntityExtras {
        // Kept at the stored position, as everything keyed by a block is on an aliased level.
        let key = self.block_entities.stored(key);
        let saved = self
            .chunks
            .get_chunk(key.0 >> 4, key.2 >> 4)
            .and_then(|chunk| chunk.saved.as_ref());
        BlockEntityExtras {
            source: saved.and_then(|s| {
                s.block_entity_sources
                    .iter()
                    .find(|(p, _)| *p == key)
                    .map(|(_, tag)| tag.clone())
            }),
            pending_loot: saved.and_then(|s| s.pending_loot.get(&key).cloned()),
        }
    }
    pub fn block_stack_id(&self, key: (i32, i32, i32)) -> horizon_core::provenance::StackId {
        let key = self.block_entities.stored(key);
        self.chunks
            .get_chunk(key.0 >> 4, key.2 >> 4)
            .and_then(|chunk| chunk.saved.as_ref())
            .and_then(|extras| extras.block_stack_ids.iter().find(|(pos, _)| *pos == key))
            .map_or(horizon_core::provenance::StackId::NONE, |(_, id)| *id)
    }

    pub fn set_block_stack_id(
        &mut self,
        key: (i32, i32, i32),
        id: horizon_core::provenance::StackId,
    ) {
        let key = self.block_entities.stored(key);
        self.with_chunk_extras(key, |extras| {
            extras.block_stack_ids.retain(|(pos, _)| *pos != key);
            if id.is_tracked() {
                extras.block_stack_ids.push((key, id));
            }
        });
    }

    pub fn clear_block_stack_id(&mut self, key: (i32, i32, i32)) {
        if self.block_stack_id(key).is_tracked() {
            self.set_block_stack_id(key, horizon_core::provenance::StackId::NONE);
        }
    }

    /// Puts back what [`World::block_entity_extras`] kept.
    pub fn set_block_entity_extras(&mut self, key: (i32, i32, i32), kept: BlockEntityExtras) {
        let key = self.block_entities.stored(key);
        self.with_chunk_extras(key, |extras| {
            extras.block_entity_sources.retain(|(p, _)| *p != key);
            extras
                .block_entity_sources
                .extend(kept.source.map(|tag| (key, tag)));
            extras.pending_loot.remove(&key);
            extras
                .pending_loot
                .extend(kept.pending_loot.map(|loot| (key, loot)));
        });
    }
    /// `LevelChunk.removeBlockEntity`: the tag a block entity was loaded or set
    /// with goes with it, so a container placed there later starts unlocked.
    pub fn forget_block_entity_source(&mut self, key: (i32, i32, i32)) {
        self.take_block_entity_source_stack_id(key);
    }

    pub fn take_block_entity_source_stack_id(
        &mut self,
        key: (i32, i32, i32),
    ) -> horizon_core::provenance::StackId {
        let key = self.block_entities.stored(key);
        let mut id = horizon_core::provenance::StackId::NONE;
        self.with_chunk_extras(key, |extras| {
            if let Some(index) = extras
                .block_stack_ids
                .iter()
                .position(|(pos, _)| *pos == key)
            {
                id = extras.block_stack_ids.swap_remove(index).1;
            }
            extras.block_entity_sources.retain(|(p, _)| *p != key);
            extras.pending_loot.remove(&key);
        });
        id
    }
    /// Run `f` on the keep-as-loaded data of the chunk holding `key`, put back
    /// for the next save (`block_entity_sources` is where Horizon restores the
    /// block entity fields its model does not hold). `key` is a stored position
    /// ([`crate::block_entities::BlockEntities::stored`]): the extras are keyed by those, and `f` compares with it.
    pub fn with_chunk_extras(
        &mut self,
        key: (i32, i32, i32),
        f: impl FnOnce(&mut crate::chunk::ChunkExtras),
    ) {
        let chunk_key = (key.0 >> 4, key.2 >> 4);
        if self
            .chunks
            .mutate_chunk(chunk_key, |chunk| {
                let chunk = Arc::make_mut(chunk);
                let mut extras = chunk
                    .saved
                    .take()
                    .map(Arc::unwrap_or_clone)
                    .unwrap_or_default();
                f(&mut extras);
                let limit = extras
                    .block_entity_sources
                    .iter()
                    .find(|(p, _)| *p == key)
                    .and_then(|(_, tag)| tag.get("horizon:stack_limit"))
                    .and_then(|tag| match tag {
                        horizon_core::nbt::Tag::Int(n) if (1..=99).contains(n) => Some(*n as u32),
                        _ => None,
                    });
                match limit {
                    Some(limit) => {
                        chunk.container_stack_limits.insert(key, limit);
                    }
                    None => {
                        chunk.container_stack_limits.remove(&key);
                    }
                }
                chunk.saved = Some(Arc::new(extras));
            })
            .is_some()
        {
            self.mark_dirty(chunk_key);
        }
    }
}

/// The game rules and difficulty a player's health reads (`Player.isInvulnerableTo`,
/// natural regeneration), kept with the world they belong to.
#[derive(Clone, Copy, Debug)]
pub struct HealthRules {
    pub difficulty: horizon_world::food::Difficulty,
    pub natural_regeneration: bool,
    /// The `drowning_damage`, `fall_damage`, `fire_damage` and
    /// `freeze_damage` rules `Player.isInvulnerableTo` reads.
    pub drowning_damage: bool,
    pub fall_damage: bool,
    pub fire_damage: bool,
    pub freeze_damage: bool,
}
impl Default for HealthRules {
    fn default() -> Self {
        Self {
            difficulty: horizon_world::food::Difficulty::Normal,
            natural_regeneration: true,
            drowning_damage: true,
            fall_damage: true,
            fire_damage: true,
            freeze_damage: true,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{DirtySections, Weather, World};
    use crate::chunk::{Chunk, MIN_Y, SECTIONS};
    use horizon_world::registry::BlockStateId;
    use std::sync::Arc;

    /// `SectionStorage.setDirty`: a loaded column is marked, a column with
    /// no data loaded is dropped (and warned) instead of queued.
    #[test]
    fn mark_dirty_drops_a_column_with_no_data_loaded() {
        let mut world = World::new(BlockStateId(0), 0);
        world.mark_dirty((4, -2));
        assert!(!world.modified.contains(&(4, -2)));
        world.chunks.insert((4, -2), Arc::new(Chunk::empty(4, -2)));
        world.mark_dirty((4, -2));
        assert!(world.modified.contains(&(4, -2)));
    }

    #[test]
    fn block_entity_neighbor_far_read_keeps_chunk_unloaded() {
        let mut world = World::new(BlockStateId(0), 0);
        world.chunks.insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        let count = world.chunks.len();
        assert!(world.loaded(15, 0));
        assert!(!world.loaded(16, 0));
        assert_eq!(world.block(16, 64, 0), BlockStateId(0));
        assert_eq!(world.chunks.len(), count);
        assert!(!world.loaded(16, 0));
    }

    #[test]
    fn container_limit_index_tracks_load_rollback_removal_and_replacement() {
        use crate::chunk::ChunkExtras;
        use horizon_core::nbt::{Compound, Tag};
        let key = (3, 70, 4);
        let mut extras = ChunkExtras::default();
        for (pos, n) in [(key, 10), ((4, 70, 4), 100), ((5, 70, 4), 0)] {
            let mut tag = Compound::new();
            tag.insert("horizon:stack_limit".into(), Tag::Int(n));
            extras.block_entity_sources.push((pos, Tag::Compound(tag)));
        }
        let mut chunk = Chunk::empty(0, 0);
        chunk.saved = Some(Arc::new(extras));
        let mut world = World::new(BlockStateId(0), 0);
        world.chunks.insert((0, 0), Arc::new(chunk));
        assert_eq!(world.container_stack_limit(key), Some(10));
        assert_eq!(world.container_stack_limit((4, 70, 4)), None);
        assert_eq!(world.container_stack_limit((5, 70, 4)), None);
        let kept = world.block_entity_extras(key);
        world.set_container_stack_limit(key, 20);
        assert_eq!(world.container_stack_limit(key), Some(20));
        world.set_block_entity_extras(key, kept);
        assert_eq!(world.container_stack_limit(key), Some(10));
        world.forget_block_entity_source(key);
        assert_eq!(world.container_stack_limit(key), None);
        world.set_container_stack_limit(key, 30);
        world.chunks.insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        assert_eq!(world.container_stack_limit(key), None);
    }

    /// On an aliased level a chest's pending loot and stack limit are kept at its stored position
    /// and found from any alias: read at the alias, a generated chest there opened empty.
    #[test]
    fn a_chests_loot_is_found_from_every_copy() {
        use crate::chunk::{ChunkExtras, PendingContainerLoot};
        use horizon_core::nbt::{Compound, Tag};
        let stored = (3, 70, 4);
        let mut extras = ChunkExtras::default();
        let loot = PendingContainerLoot {
            table: Tag::String("minecraft:chests/ruined_portal".into()),
            seed: Some(Tag::Long(7)),
        };
        extras.pending_loot.insert(stored, loot.clone());
        let mut tag = Compound::new();
        tag.insert("horizon:stack_limit".into(), Tag::Int(10));
        extras
            .block_entity_sources
            .push((stored, Tag::Compound(tag)));
        let mut chunk = Chunk::empty(0, 0);
        chunk.saved = Some(Arc::new(extras));
        let mut world = World::new(BlockStateId(0), 0);
        // X repeats every four chunks, 64 blocks.
        world.set_alias(crate::chunk_map::tests::repeat_x(4));
        world.chunks.insert((0, 0), Arc::new(chunk));
        for x in [3, 67, -61] {
            let at = (x, 70, 4);
            assert_eq!(
                world.block_entity_extras(at).pending_loot,
                Some(loot.clone()),
                "x {x}"
            );
            assert_eq!(world.container_stack_limit(at), Some(10), "x {x}");
        }
        // A lock set at one copy locks every copy.
        let mut lock = Compound::new();
        lock.insert("lock".into(), Tag::Compound(Compound::new()));
        world.set_block_lock((67, 70, 4), &Tag::Compound(lock));
        for x in [3, 67, -61] {
            assert!(world.block_lock((x, 70, 4)).is_some(), "lock at x {x}");
        }
        // A custom name set at one copy names every copy; clearing it at another clears it.
        assert!(world.set_block_name((-61, 70, 4), Some(Tag::String("Box".into()))));
        for x in [3, 67, -61] {
            assert_eq!(
                world.block_name((x, 70, 4)),
                Some(&Tag::String("Box".into()))
            );
        }
        assert!(!world.set_block_name((3, 70, 4), Some(Tag::String("Box".into()))));
        assert!(world.set_block_name((67, 70, 4), None));
        assert!(world.block_name((3, 70, 4)).is_none());
        // So does a components map set at another.
        let mut components = Compound::new();
        let mut map = Compound::new();
        map.insert("minecraft:custom_name".into(), Tag::String("Box".into()));
        components.insert("components".into(), Tag::Compound(map));
        assert!(world.set_block_entity_metadata((-61, 70, 4), &Tag::Compound(components)));
        for x in [3, 67, -61] {
            let source = world.block_entity_source((x, 70, 4)).expect("source");
            assert!(source.get("components").is_some(), "components at x {x}");
        }
    }

    /// `/weather thunder` then `/weather clear` in a frozen world: the levels sit at their
    /// targets at every partial tick, where a tick of fading would have moved them 0.01.
    #[test]
    fn settled_weather_shows_its_targets_at_any_partial_tick() {
        let mut weather = Weather {
            raining: true,
            thundering: true,
            rain_level: (0.25, 0.26),
            ..Weather::default()
        };
        weather.settle_levels();
        for partial in [0.0, 0.37, 1.0] {
            assert_eq!(weather.levels(partial), (1.0, 1.0), "{partial}");
        }
        weather.raining = false;
        weather.thundering = false;
        weather.settle_levels();
        assert_eq!(weather.levels(0.5), (0.0, 0.0));
    }

    /// Every block write marks the same section set the 27-cell loop did, but
    /// only the distinct keys: one in the interior, a neighbour section on a
    /// section face, a neighbour column on a chunk border and the diagonal at
    /// a corner (eight keys at a corner on a section face).
    #[test]
    fn writes_mark_exactly_the_reachable_sections() {
        let mut world = World::new(BlockStateId(0), 0);
        world.chunks.insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        for (x, y, z) in [
            (3, 70, 3),
            (0, 70, 3),
            (15, 70, 3),
            (3, 70, 0),
            (0, 70, 0),
            (15, 70, 15),
            (0, MIN_Y, 0),
            (0, 80, 0),
            (15, MIN_Y + SECTIONS as i32 * 16 - 1, 15),
        ] {
            world.dirty_sections.clear();
            world.set(x, y, z, BlockStateId(1)).unwrap();
            let mut expected = DirtySections::default();
            for dz in -1..=1 {
                for dy in -1..=1 {
                    for dx in -1..=1 {
                        let (bx, by, bz) = (x + dx, y + dy, z + dz);
                        let s = (by - MIN_Y) >> 4;
                        if (0..SECTIONS as i32).contains(&s) {
                            expected.insert((bx >> 4, s, bz >> 4));
                        }
                    }
                }
            }
            let mut got: Vec<_> = world.dirty_sections.columns().collect();
            let mut want: Vec<_> = expected.columns().collect();
            got.sort_unstable_by_key(|&(column, _)| column);
            want.sort_unstable_by_key(|&(column, _)| column);
            assert_eq!(got, want, "write at {x} {y} {z}");
            if (x & 15, z & 15) == (3, 3) {
                assert_eq!(world.dirty_sections.len(), 1);
            }
            if (x & 15, z & 15, y & 15) == (0, 0, 0) && y > MIN_Y {
                // Four columns, each with the section below and this one.
                assert_eq!(world.dirty_sections.len(), 8);
            }
        }
        // A face at the top of section 0 reads two above it, at Y 1 of section 1.
        world.mesh_reads_two_above = true;
        world.dirty_sections.clear();
        world.set(3, MIN_Y + 17, 3, BlockStateId(1)).unwrap();
        assert!(world.dirty_sections.contains(&(0, 0, 0)));
    }

    #[test]
    fn a_block_entity_change_marks_every_resident_section_of_the_3x3_columns() {
        let mut world = World::new(BlockStateId(0), 0);
        for column in [(0, 0), (1, 0), (0, 1), (-1, -1)] {
            world
                .chunks
                .insert(column, Arc::new(Chunk::empty(column.0, column.1)));
        }
        world.mark_block_dirty(8, 70, 8);
        assert_eq!(world.dirty_sections.len(), 4 * SECTIONS);
        assert!(world.dirty_sections.contains(&(1, 0, 0)));
        assert!(world.dirty_sections.contains(&(0, SECTIONS as i32 - 1, 1)));
        assert!(world.dirty_sections.column(1, 1).is_empty());
        world.dirty_sections.clear();
        world.mark_block_dirty(8, MIN_Y - 1, 8);
        assert!(world.dirty_sections.is_empty());
        world.mark_block_dirty(40, 70, 40);
        assert!(world.dirty_sections.is_empty());
    }

    /// `ChunkAccess.getNoiseBiome` clamps the cell to the level. An End chunk read back from a
    /// save holds the table's first biome in the sections its widened column adds below Y 0
    /// and above 255, which a read there must not reach.
    #[test]
    fn noise_biome_reads_stay_inside_the_level() {
        use crate::chunk::LevelShape;
        let mut world = World::new(BlockStateId(0), 0);
        world.shape = LevelShape::END;
        // The column runs -64..320: quart rows 16..80 are the level's 0..256.
        let mut chunk = Chunk::with_layout(0, 0, LevelShape::END.column());
        for qy in 16..80 {
            let biome = match qy {
                16 => 5,
                79 => 6,
                _ => 7,
            };
            for qz in 0..4 {
                for qx in 0..4 {
                    chunk.set_biome_cell(qx, qy, qz, biome);
                }
            }
        }
        world.chunks.insert((0, 0), Arc::new(chunk));
        for (y, biome) in [
            (-64, 5),
            (-4, 5),
            (-1, 5),
            (0, 5),
            (3, 5),
            (4, 7),
            (251, 7),
            (252, 6),
            (255, 6),
            (256, 6),
            (319, 6),
        ] {
            assert_eq!(world.noise_biome(9, y, 9), Some(biome), "y {y}");
        }
        assert_eq!(world.noise_biome(16, 0, 0), None);
    }

    /// Wherever the eight candidate cells agree, the zoom's own choice holds
    /// that same biome, across chunk, section and level edges.
    #[test]
    fn agreed_zoom_cell_reads_the_zoomed_biome() {
        use horizon_core::{biome::BiomeZoom, position::BlockPos};
        let mut world = World::new(BlockStateId(0), 0);
        for cx in -1..=1 {
            for cz in -1..=1 {
                let mut chunk = Chunk::empty(cx, cz);
                // The lower sections keep their single-value palettes.
                for qy in 8..SECTIONS as i32 * 4 {
                    for qz in 0..4 {
                        for qx in 0..4 {
                            // Patches a few cells wide, so both outcomes occur.
                            let patch = ((cx * 4 + qx) >> 2) + (qy >> 3) + ((cz * 4 + qz) >> 1);
                            chunk.set_biome_cell(qx, qy, qz, patch.rem_euclid(3) as u16);
                        }
                    }
                }
                world.chunks.insert((cx, cz), Arc::new(chunk));
            }
        }
        let zoom = BiomeZoom::new(0x0123_4567_89ab_cdef);
        let (mut agreed, mut differed) = (0, 0);
        for x in -13..29 {
            for z in -13..29 {
                for y in (MIN_Y - 3..MIN_Y + 48).chain(316..324) {
                    let chosen = zoom.quart_at_block(BlockPos::new(x, y, z)).map(|q| q << 2);
                    let zoomed = world.noise_biome(chosen[0], chosen[1], chosen[2]);
                    match world.agreed_zoom_cell(x, y, z) {
                        Some([x, y, z]) => {
                            agreed += 1;
                            assert_eq!(world.noise_biome(x, y, z), zoomed);
                        }
                        None => differed += 1,
                    }
                }
            }
        }
        assert!(agreed > 0 && differed > 0, "{agreed} {differed}");
        assert_eq!(world.agreed_zoom_cell(31, 0, 0), None, "unloaded chunk");
    }

    /// A box misses a state only where no section it reaches lists it, and
    /// unloaded columns or heights past the world count as their air.
    #[test]
    fn may_hold_reads_the_palettes_of_the_reached_sections() {
        let mut world = World::new(BlockStateId(0), 0);
        let mut chunk = Chunk::empty(0, 0);
        chunk.set(3, 70, 3, 9);
        world.chunks.insert((0, 0), Arc::new(chunk));
        let nine = |s: BlockStateId| s.0 == 9;
        // The section of y 64..80 holds 9, the one below does not.
        assert!(world.may_hold([0, 64, 0], [1, 65, 1], nine));
        assert!(world.may_hold([10, 79, 10], [12, 80, 12], nine));
        assert!(!world.may_hold([0, 50, 0], [15, 63, 15], nine));
        // A box over the unloaded column next door sees only air.
        assert!(!world.may_hold([16, 70, 0], [17, 71, 1], nine));
        assert!(world.may_hold([16, 70, 0], [17, 71, 1], |s| s.0 == 0));
        // Past the top, and the palette of air below it.
        assert!(!world.may_hold([0, 400, 0], [0, 401, 0], nine));
        assert!(world.may_hold([0, 400, 0], [0, 401, 0], |s| s.0 == 0));
        // An extreme height must not overflow the section arithmetic.
        assert!(!world.may_hold([0, i32::MAX, 0], [0, i32::MAX, 0], nine));
        assert!(world.may_hold([0, i32::MAX, 0], [0, i32::MAX, 0], |s| s.0 == 0));
    }
}

/// A block entity's fields kept beside its model ([`World::block_entity_extras`]).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct BlockEntityExtras {
    pub source: Option<horizon_core::nbt::Tag>,
    pub pending_loot: Option<crate::chunk::PendingContainerLoot>,
}

#[cfg(test)]
mod region_tests {
    use super::*;

    /// An edit lit at the edge of a region's part of the level, beside a chunk another region holds, sent light
    /// that way that was not applied. When the chunk comes into the world, the chunks around the edit are lit
    /// again; an edit still beside a gap waits for the chunk it lacks.
    #[test]
    fn light_from_an_edit_beside_a_gap_is_redone_when_the_chunk_beside_it_arrives() {
        let mut region = World::new(BlockStateId(0), 1);
        for x in 0..2 {
            region.chunks.insert((x, 0), Arc::new(Chunk::empty(x, 0)));
        }
        // Chunk 1's edit had no chunk 2 to light; chunk 0's edit had no chunk -1 either, and still has none.
        region.seam_light.insert((1, 0));
        region.seam_light.insert((0, 0));
        let mut next = World::new(BlockStateId(0), 1);
        next.chunks.insert((2, 0), Arc::new(Chunk::empty(2, 0)));
        for z in [-1, 1] {
            for x in 0..3 {
                region.chunks.insert((x, z), Arc::new(Chunk::empty(x, z)));
            }
        }
        region.take_back(next);
        // Chunk 1's 3 x 3 is whole now: it and its neighbours are lit again.
        for x in 0..3 {
            for z in -1..=1 {
                assert!(region.dirty_light.contains(&(x, z)), "{x},{z}");
            }
        }
        assert!(!region.seam_light.contains(&(1, 0)));
        // Chunk 0 still lacks chunk -1: it waits.
        assert!(region.seam_light.contains(&(0, 0)));
    }

    /// Two regions' worlds go out with their chunks and per-chunk records, log what their ticks changed, and
    /// everything comes back to the one world.
    #[test]
    fn lent_worlds_come_back_with_what_their_ticks_logged() {
        let mut world = World::new(BlockStateId(0), 1);
        for x in 0..4 {
            world.chunks.insert((x, 0), Arc::new(Chunk::empty(0, 0)));
            world.inhabited.insert((x, 0), 10 + i64::from(x));
        }
        world.game_time = 77;
        world.chest_openers.insert((1, 64, 1), (2, 3.0));
        world.chest_openers.insert((33, 64, 1), (1, 4.0));
        let mut parts = world.lend(2, |(x, _)| Some((x / 2) as usize), &[5, 6], None);
        assert_eq!(world.chunks.len(), 0);
        assert_eq!(parts[0].chunks.len(), 2);
        assert_eq!(parts[1].game_time, 77);
        assert_eq!(parts[0].chest_openers.len(), 1);
        assert_eq!(parts[0].inhabited.len(), 2);
        // Region 1's tick edits something in its chunk 3.
        parts[1].modified.insert((3, 0));
        parts[1].dirty_light.insert((3, 0));
        parts[1].revision += 1;
        // Region 0 wrote one block too: both count.
        parts[0].revision += 1;
        for part in parts {
            world.take_back(part);
        }
        assert_eq!(world.chunks.len(), 4);
        assert_eq!(world.inhabited[&(3, 0)], 13);
        assert!(world.modified.contains(&(3, 0)));
        assert!(world.dirty_light.contains(&(3, 0)));
        assert_eq!(world.revision, 2);
        assert_eq!(world.chest_openers.len(), 2);
    }

    /// A chest the region closed, and a name it dropped, are gone from the world when it comes back.
    #[test]
    fn a_closed_chest_and_a_dropped_name_do_not_come_back() {
        let mut world = World::new(BlockStateId(0), 1);
        world.chunks.insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        world.chunks.insert((5, 0), Arc::new(Chunk::empty(0, 0)));
        world.chest_openers.insert((1, 64, 1), (2, 3.0));
        world
            .block_names
            .insert((2, 64, 2), horizon_core::nbt::Tag::String("old".into()));
        // Another chunk, not lent: stays.
        world.chest_openers.insert((81, 64, 1), (1, 4.0));
        let mut parts = world.lend(1, |(x, _)| (x == 0).then_some(0), &[5], None);
        parts[0].chest_openers.clear();
        parts[0].block_names.clear();
        world.take_back(parts.remove(0));
        assert_eq!(world.chest_openers.len(), 1);
        assert!(world.chest_openers.contains_key(&(81, 64, 1)));
        assert!(world.block_names.is_empty());
    }
}

#[cfg(test)]
mod region_stamp_tests {
    use super::*;

    fn world() -> World {
        let mut w = World::new(BlockStateId(0), 0);
        for (x, z) in [(0, 0), (1, 0), (0, 1), (1, 1), (5, 5)] {
            w.chunks.insert((x, z), Arc::new(Chunk::empty(x, z)));
        }
        w
    }

    /// A stamp changes when a block of the box is written (even to the same value's neighbour in
    /// its section), when a chunk of the box is replaced or appears, and not for a write in a
    /// section the box does not reach.
    #[test]
    fn a_region_stamp_follows_the_writes_of_its_sections() {
        let mut w = world();
        let (lo, hi) = ([10, 0, 10], [20, 3, 20]);
        let a = w.region_stamp(lo, hi).unwrap();
        assert_eq!(a, w.region_stamp(lo, hi).unwrap(), "nothing written");
        w.set(80, 0, 80, BlockStateId(1)).unwrap();
        assert_eq!(a, w.region_stamp(lo, hi).unwrap(), "a write in chunk 5,5");
        w.set(12, 100, 12, BlockStateId(1)).unwrap();
        assert_eq!(
            a,
            w.region_stamp(lo, hi).unwrap(),
            "a write in another section of the column"
        );
        w.set(12, 1, 12, BlockStateId(1)).unwrap();
        let b = w.region_stamp(lo, hi).unwrap();
        assert_ne!(a, b, "a write in the box's section");
        w.set(12, 1, 12, BlockStateId(0)).unwrap();
        assert_ne!(
            b,
            w.region_stamp(lo, hi).unwrap(),
            "written back is still a write"
        );
        // A chunk replaced by an equal copy is another container.
        let before = w.region_stamp(lo, hi).unwrap();
        let copy = Arc::new(Chunk::empty(0, 0));
        w.chunks.insert((0, 0), copy);
        assert_ne!(before, w.region_stamp(lo, hi).unwrap(), "a chunk replaced");
        // A column that is missing, then loaded.
        let far = ([200, 0, 200], [201, 3, 201]);
        let missing = w.region_stamp(far.0, far.1).unwrap();
        w.chunks.insert((12, 12), Arc::new(Chunk::empty(12, 12)));
        assert_ne!(
            missing,
            w.region_stamp(far.0, far.1).unwrap(),
            "a column loaded"
        );
        assert!(
            w.region_stamp([0, -64, 0], [40, 300, 40]).is_none(),
            "a box of too many sections"
        );
    }
}
