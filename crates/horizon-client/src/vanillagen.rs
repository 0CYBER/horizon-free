//! Binds `horizon_world`'s vanilla overworld generator (noise terrain,
//! aquifers, surface rules, carvers and placed features) to chunk streaming.
use crate::{
    biome::Biomes,
    chunk::{BIOME_STRATEGY, BLOCK_BIOME_STRATEGY, Chunk, ColumnLayout, Section, block_strategy},
    save::SavedProto,
    streaming::{ChunkGenerator, LodSampler, Proto},
};
use horizon_core::{
    nbt::Compound,
    paletted::PalettedContainer,
    position::ChunkPos,
    ticks::{ProtoChunkTicks, SavedTick, TickTypeId},
};
use horizon_items::saved_items::drop_undecodable;
use std::{path::Path, sync::Arc};
use {
    horizon_core::nbt::Tag,
    horizon_world::{
        heightmap::HeightmapType,
        item_defaults::ItemData,
        registry::BlockRegistry,
        retrogen::BelowZeroRetrogen,
        worldgen::{
            biome_source::regions::RegionLayout,
            generator::{
                GeneratorData, GeneratorWorker, OverworldGenerator, ProtoChunk, SurfaceSample,
            },
            overrides::WorldgenOverrides,
            structure::legacy::PieceRandom,
            terrain::{PackedSection, PreLightChunkStage},
        },
    },
};
pub mod ahead;
mod lod;
mod structure_mobs;
use lod::VanillaLodSampler;
use structure_mobs::StructureMobFinalizer;

/// The references a saved chunk keeps for its structure start: `(structure, chunk x, chunk z)`.
pub type SavedReferences = std::sync::Arc<dyn Fn(&str, i32, i32) -> i32 + Send + Sync>;

/// Borrowed generation inputs from the owner's published resource tables.
#[derive(Clone, Copy)]
pub struct TerrainResources<'a> {
    pub data: Option<&'a horizon_assets::resource_source::ResourceSource>,
    pub dir: &'a Path,
    pub registry: &'a BlockRegistry,
    pub biomes: &'a Biomes,
    pub item_data: &'a Arc<ItemData>,
}

pub struct VanillaTerrain {
    generator: OverworldGenerator,
    /// Generator biome index -> client biome table index.
    biome_map: Vec<u16>,
    /// Loot tables for generated containers.
    structure_mobs: Arc<StructureMobFinalizer>,
    /// A worker for structure queries from the game thread.
    query: std::sync::Mutex<Option<GeneratorWorker>>,
    /// Block state id -> block index, the game's block tick type: worldgen
    /// schedules block ticks by default state id.
    tick_blocks: Vec<u32>,
    /// Block index -> default state id: `tick_blocks` the other way.
    tick_states: Vec<u32>,
    /// Block state id -> the block entity type of its block, if it has one.
    block_entity_types: Vec<Option<&'static str>>,
    seed: i64,
    /// The start chunks an exploration map pointed at, by structure name: a
    /// skip check reads the set by name, without a String per candidate.
    referenced: std::sync::Mutex<
        crate::fast_hash::FxHashMap<String, crate::fast_hash::FxHashSet<(i32, i32)>>,
    >,
    reference_file: std::sync::Mutex<Option<std::path::PathBuf>>,
    saved_references: std::sync::Mutex<Option<SavedReferences>>,
    /// Each saved chunk's reference count as the skip check last read it, by
    /// structure name: a saved chunk's record does not change while the world
    /// is open, so the first map that searches past it is the last to read it
    /// (vanilla's `StructureCheck` keeps its answers for the session too).
    saved_checked: std::sync::Mutex<
        crate::fast_hash::FxHashMap<String, crate::fast_hash::FxHashMap<(i32, i32), i32>>,
    >,
    /// Held by an exploration map's search from its skip check to the reference it adds: two regions that make a
    /// map at once never point both at the same start (`getMaxReferences` is one).
    map_search: std::sync::Mutex<()>,
    map_warmup: std::sync::OnceLock<Option<std::thread::JoinHandle<()>>>,
    dimension: String,
    /// When the last proto chunk was generated, in milliseconds since
    /// `created`: the ring search waits for a pause in generation.
    last_proto: std::sync::atomic::AtomicU64,
    created: std::time::Instant,
    /// A superflat generator (`FlatLevelSource`).
    flat: bool,
    /// A mod's chunk generator with vanilla stages: its terrain is no noise to draw far away.
    mod_terrain: bool,
    /// The level's chunk alias (`set_alias`).
    alias: std::sync::RwLock<horizon_core::chunk_alias::LevelAlias>,
    /// The last generator built for another seed by [`generate_scratch`](Self::generate_scratch),
    /// so a command that asks chunk after chunk builds the pipeline once.
    scratch_generator: std::sync::Mutex<Option<(i64, OverworldGenerator)>>,
    /// A new world's first chunks, made while the server started.
    ahead: Option<Arc<ahead::Ahead>>,
}

impl Drop for VanillaTerrain {
    fn drop(&mut self) {
        // The worker never owns the terrain. Checking the strong count stops
        // the scan after the current read, before we release the save.
        if let Some(Some(worker)) = self.map_warmup.take() {
            let _ = worker.join();
        }
    }
}

/// One 16-high section of a chunk generated on the side by [`VanillaTerrain::generate_scratch`].
pub struct ScratchSection {
    /// The section's index: block y `section_y * 16` to `section_y * 16 + 15`.
    pub section_y: i32,
    /// The 4096 block states, index `(y << 8) | (z << 4) | x` inside the section.
    pub blocks: Vec<horizon_world::registry::BlockStateId>,
    /// The 64 biome cells (4x4x4 blocks), index `(y << 4) | (z << 2) | x` inside the section.
    pub biomes: Vec<String>,
}

/// Why [`VanillaTerrain::generate_scratch`] built nothing.
#[derive(Debug, PartialEq, Eq)]
pub enum ScratchError {
    /// A seed other than the level's was asked of a generator that cannot be built again from
    /// its level (a superflat world, a mod's chunk generator).
    SeedUnsupported,
    /// The generator failed on a chunk of the ring, with its message.
    Failed(String),
}
/// The far ring of a mod's terrain: none, as for the mod's terrain alone.
struct NoFarGround;
impl LodSampler for NoFarGround {
    fn sample(&mut self, _: i32, _: i32) -> Option<crate::lod::Surface> {
        None
    }
}
/// A proto chunk, or the position of one whose generation failed.
enum VanillaProto {
    Ready(Box<ResidentProto>),
    Failed(i32, i32),
}
/// Generator terrain plus the resident biome cells read from disk. The cells use
/// the world's shared biome table, so even names absent from generator data survive.
struct ResidentProto {
    terrain_chunk: ProtoChunk,
    saved_biomes: Option<SavedBiomeCells>,
    saved_noise_biomes: Option<Vec<PalettedContainer>>,
    /// `Chunk::stand_in` of the chunk this becomes.
    stand_in: bool,
    /// A saved chunk under upgrade: the structures it references as saved, which stay.
    old_structures: Option<StructureRefs>,
    /// From `SavedProto`: the saved items are decoded as the chunk finishes.
    item_registry: Option<Arc<horizon_client_core::registries::Registries>>,
}
type StructureRefs = Vec<(Arc<str>, (i32, i32))>;
struct SavedBiomeCells {
    min_y: i32,
    sections: Vec<PalettedContainer>,
}
impl SavedBiomeCells {
    fn capture(column: &Chunk) -> Self {
        Self {
            min_y: column.min_y(),
            sections: column.sections.iter().map(|s| s.biomes.clone()).collect(),
        }
    }
    fn apply(&self, column: &mut Chunk) {
        for (index, biomes) in self.sections.iter().enumerate() {
            let y = self.min_y + index as i32 * 16;
            if let Some(target) = column.layout().section_index(y) {
                Arc::make_mut(&mut column.sections[target]).biomes = biomes.clone();
            }
        }
    }
}
impl std::ops::Deref for ResidentProto {
    type Target = ProtoChunk;
    fn deref(&self) -> &ProtoChunk {
        &self.terrain_chunk
    }
}
impl std::ops::DerefMut for ResidentProto {
    fn deref_mut(&mut self) -> &mut ProtoChunk {
        &mut self.terrain_chunk
    }
}
impl ResidentProto {
    fn column(&self, terrain: &VanillaTerrain) -> Chunk {
        let mut column = terrain.column(self);
        if let Some(saved) = &self.saved_biomes {
            saved.apply(&mut column);
        }
        column.stand_in = self.stand_in;
        if let Some(saved) = &self.old_structures {
            keep_old_structures(&mut column, saved);
        }
        column
    }
}
/// Puts the pieces of `start` in the `saved` start they were loaded from.
fn update_pieces(saved: &mut Compound, start: Tag) {
    let (Some(Tag::List(old)), Tag::Compound(mut start)) = (saved.get(&"Children".into()), start)
    else {
        return;
    };
    // Fewer pieces: a start that did not load whole, which only its saved form still has.
    if let Some(new @ Tag::List(_)) = start.remove(&"Children".into())
        && matches!(&new, Tag::List(new) if new.len() == old.len())
    {
        saved.insert("Children".into(), new);
    }
}
/// An upgrading chunk keeps the structure data it was saved with, and takes a new start only
/// when that lies in the upgrade's height (`ProtoChunk.setStartForStructure`). The saved starts
/// take what decoration changed in their pieces, such as a mineshaft's placed spawner.
fn keep_old_structures(column: &mut Chunk, saved: &[(Arc<str>, (i32, i32))]) {
    for reference in saved {
        if !column.structure_refs.contains(reference) {
            column.structure_refs.push(reference.clone());
        }
    }
    let starts = std::mem::take(&mut column.structure_starts);
    let starts: Vec<_> = starts
        .iter()
        .filter_map(|s| {
            let fits = s.bounding_box.min[1] >= -64 && s.bounding_box.max[1] <= -1;
            Some((s.name.as_str(), fits, s.save()?))
        })
        .collect();
    if starts.is_empty() {
        return;
    }
    let extras = Arc::make_mut(column.saved.get_or_insert_default());
    let compound = |tag: &mut Compound, key: &str| {
        tag.entry(key.into())
            .or_insert_with(|| Tag::Compound(Compound::new()));
    };
    compound(&mut extras.root, "structures");
    if let Some(Tag::Compound(structures)) = extras.root.get_mut(&"structures".into()) {
        compound(structures, "starts");
        if let Some(Tag::Compound(kept)) = structures.get_mut(&"starts".into()) {
            for (name, fits, start) in starts {
                match kept.get_mut(&name.into()) {
                    Some(Tag::Compound(saved)) => update_pieces(saved, start),
                    Some(_) => {}
                    None if fits => {
                        kept.insert(name.into(), start);
                    }
                    None => {}
                }
            }
        }
    }
}
/// WorldGenRegion.setBlock gives every block with a block entity a new
/// one: the blocks nothing placed data for (a sculk patch's sensors) get
/// vanilla's defaults.
fn add_default_block_entities(kinds: &[Option<&str>], out: &mut Chunk, raw: &mut Vec<Tag>) {
    let kind = |v: u32| kinds.get(v as usize).copied().flatten();
    let mut states = [0u32; 4096];
    for (si, section) in out.sections.iter().enumerate() {
        if !section.blocks.maybe_has(|v| kind(v).is_some()) {
            continue;
        }
        section.unpack(&mut states);
        for (i, &v) in states.iter().enumerate() {
            // `MovingPistonBlock.newBlockEntity` is null: only a moving block brings one.
            let Some(id) = kind(v).filter(|id| *id != "minecraft:piston") else {
                continue;
            };
            let i = i as i32;
            let pos = [
                out.x * 16 + (i & 15),
                out.min_y() + si as i32 * 16 + (i >> 8),
                out.z * 16 + ((i >> 4) & 15),
            ];
            let at = |t: &Tag| {
                ["x", "y", "z"]
                    .iter()
                    .zip(pos)
                    .all(|(k, p)| t.get(k) == Some(&Tag::Int(p)))
            };
            if raw.iter().any(at) || out.block_entities.iter().any(|(p, _)| *p == pos.into()) {
                continue;
            }
            let tag = Tag::compound([
                ("id", Tag::String(id.into())),
                ("x", Tag::Int(pos[0])),
                ("y", Tag::Int(pos[1])),
                ("z", Tag::Int(pos[2])),
            ]);
            let tag = crate::block_entity_nbt::canonical(&tag).unwrap_or(tag);
            match crate::save::decode_block_entity(&tag) {
                Some(modelled) => out.block_entities.push(modelled),
                None => raw.push(tag),
            }
        }
    }
}

/// Whether `saved` was written by a Horizon build of December 2026 that had loaded the chunk
/// before. Each time it counted the record's sections from the column's floor and wrote them from
/// the level's, `step` sections above it: the biomes moved up by the difference and the table's
/// first biome filled the sections below. The block biomes stayed in place (`block`, in a section),
/// so they contradict that filling, which they never do in a sound record. Only such a record,
/// whose other sections are the generator's own, moved, is taken for one.
fn noise_biomes_saved_too_high(
    saved: &[PalettedContainer],
    step: usize,
    block: impl Fn(usize, [i32; 3]) -> u32,
    generated: impl FnOnce() -> Vec<[u32; 64]>,
) -> bool {
    let mut sections = saved.iter().enumerate();
    if step == 0 || !sections.any(|(i, s)| crate::save::is_only_filled(s, |at| block(i, at))) {
        return false;
    }
    let generated = generated();
    (1..=saved.len().div_ceil(step)).any(|times| {
        let (filler, moved) = saved.split_at((times * step).min(saved.len()));
        filler.iter().all(|section| section.is_uniform(0))
            && moved.iter().zip(&generated).all(|(section, generated)| {
                let mut values = [0u32; 64];
                section.unpack(&mut values);
                values == *generated
            })
    })
}

impl VanillaTerrain {
    /// Saved quart biomes as the generator's ids, by section; `None` for one it doesn't know.
    /// Saved ids belong to the client's biome table. The generator has its own ordering and
    /// cannot index biomes removed with a mod.
    fn generator_biomes(
        &self,
        saved: &[PalettedContainer],
    ) -> Vec<[Option<horizon_world::worldgen::biome::BiomeId>; 64]> {
        let by_saved_id: std::collections::HashMap<_, _> = self
            .biome_map
            .iter()
            .enumerate()
            .rev()
            .map(|(index, &id)| {
                (
                    u32::from(id),
                    horizon_world::worldgen::biome::BiomeId(index as u32),
                )
            })
            .collect();
        saved
            .iter()
            .map(|container| {
                let mut values = [0u32; 64];
                container.unpack(&mut values);
                std::array::from_fn(|i| by_saved_id.get(&values[i]).copied())
            })
            .collect()
    }
    /// The noise biomes of `chunk`'s own generation, by section, as saved ids.
    fn generated_noise_biomes(&self, chunk: &ProtoChunk) -> Vec<[u32; 64]> {
        let id = |id: horizon_world::worldgen::biome::BiomeId| {
            u32::from(self.biome_map.get(id.0 as usize).copied().unwrap_or(0))
        };
        chunk
            .noise_biome_sections()
            .map(|section| section.map(id))
            .collect()
    }
    /// Generated native entities use their declared type; undeclared signs
    /// keep their template's vanilla type and start with editable text.
    pub fn add_mod_signs(&mut self, facts: &crate::blocks::BlockFacts) {
        for (state, kind) in self.block_entity_types.iter_mut().enumerate() {
            let state = horizon_world::registry::BlockStateId(state as u32);
            let block = facts.get(state);
            if let Some(declared) = crate::block_entity_types::type_for(&block.name) {
                *kind = Some(declared);
            } else if let Some(kind_id) = crate::lan::chunks::block_entity_type(&block.name) {
                *kind = Some(kind_id);
            } else if let Some(form) = block.sign_form() {
                *kind = Some(form.block_entity_type());
            }
        }
    }
    fn client_surface(&self, surface: SurfaceSample) -> crate::lod::Surface {
        crate::lod::Surface {
            height: surface.height,
            state: surface.state,
            water: surface.water,
            biome: self
                .biome_map
                .get(surface.biome.0 as usize)
                .copied()
                .unwrap_or(0),
        }
    }
    pub fn new(resources: TerrainResources<'_>, seed: i64) -> crate::Result<Self> {
        Self::for_dimension(resources, seed, "minecraft:overworld")
    }
    pub fn for_dimension(
        resources: TerrainResources<'_>,
        seed: i64,
        dimension: &str,
    ) -> crate::Result<Self> {
        Self::for_world(resources, seed, "minecraft:normal", dimension, true)
    }
    /// A dimension of a world preset (`worldgen/world_preset`) whose
    /// `generate_structures` is `structures` (`ChunkGenerator.createStructures`
    /// and `findNearestMapStructure` do nothing without).
    pub fn for_world(
        resources: TerrainResources<'_>,
        seed: i64,
        preset: &str,
        dimension: &str,
        structures: bool,
    ) -> crate::Result<Self> {
        let none = WorldgenOverrides::default();
        Self::for_world_with(resources, &none, seed, preset, dimension, structures)
    }
    /// `for_world` with the world's data packs over the bundle at `dir`
    /// (`datapack::worldgen_overrides`).
    pub fn for_world_with(
        resources: TerrainResources<'_>,
        overrides: &WorldgenOverrides,
        seed: i64,
        preset: &str,
        dimension: &str,
        structures: bool,
    ) -> crate::Result<Self> {
        Self::for_world_with_settings(
            resources, overrides, seed, preset, dimension, structures, None, None,
        )
    }
    /// `for_world_with` with the saved dimension's generator and type, below
    /// any dimension supplied by the world's data packs, and its saved biome region layout.
    pub fn for_world_with_settings(
        resources: TerrainResources<'_>,
        overrides: &WorldgenOverrides,
        seed: i64,
        preset: &str,
        dimension: &str,
        structures: bool,
        saved_stem: Option<&serde_json::Value>,
        regions: Option<Arc<RegionLayout>>,
    ) -> crate::Result<Self> {
        let data: Arc<GeneratorData> = shared_resource_data(resources, overrides)?;
        if let Some(ahead) = ahead::take(
            &data,
            seed,
            preset,
            dimension,
            structures,
            saved_stem,
            regions.is_some(),
        ) {
            let mut terrain =
                Self::assemble(resources, ahead.generator().clone(), seed, dimension)?;
            terrain.ahead = Some(ahead);
            return Ok(terrain);
        }
        // Its decoration too, the first time a biome source asks for it.
        let generator = crate::spans::startup::time("worldgen.generator", || {
            OverworldGenerator::for_world_with_settings(
                data, seed, preset, dimension, structures, saved_stem, regions,
            )
        })?;
        Self::assemble(resources, generator, seed, dimension)
    }
    /// A superflat overworld of dimension type `level_type` with the structures its settings allow
    /// (`FlatLevelSource`: its layers, `structure_overrides` and the fixed biome).
    pub fn for_flat(
        resources: TerrainResources<'_>,
        overrides: &WorldgenOverrides,
        seed: i64,
        flat: &horizon_world::worldgen::generator::FlatSettings,
        structures: bool,
        level_type: &serde_json::Value,
    ) -> crate::Result<Self> {
        let data: Arc<GeneratorData> = shared_resource_data(resources, overrides)?;
        let generator = OverworldGenerator::flat(data, seed, flat, structures, level_type)?;
        let mut terrain = Self::assemble(resources, generator, seed, "minecraft:overworld")?;
        terrain.flat = true;
        Ok(terrain)
    }
    /// A level of a mod's chunk generator that asks for vanilla stages: its terrain, then the
    /// stages, over the noise settings and biome source of `stem` (the level's, as a pack or
    /// the save gives it). `structures` is the world's `generate_structures`.
    pub fn for_mod(
        resources: TerrainResources<'_>,
        overrides: &WorldgenOverrides,
        seed: i64,
        dimension: &str,
        stem: &serde_json::Value,
        generator: Arc<dyn horizon_world::worldgen::mod_generators::ModChunkGenerator>,
        structures: bool,
    ) -> crate::Result<Self> {
        let data: Arc<GeneratorData> = shared_resource_data(resources, overrides)?;
        let generator =
            OverworldGenerator::for_mod(data, seed, dimension, stem, generator, structures)?;
        let mut terrain = Self::assemble(resources, generator, seed, dimension)?;
        terrain.mod_terrain = true;
        Ok(terrain)
    }
    /// `ChunkGenerator.getSeaLevel`: the active generator's loaded setting.
    pub fn sea_level(&self) -> i32 {
        self.generator.sea_level()
    }
    /// Whether this terrain was built by `FlatLevelSource` (`minecraft:flat`).
    pub fn is_flat(&self) -> bool {
        self.flat
    }
    /// Whether the terrain is the noise's: not a superflat world's layers or a mod's chunk
    /// generator's terrain, whose `spawnOriginalMobs` places nothing and whose far ring is not
    /// the noise's.
    pub fn noise_ground(&self) -> bool {
        !self.flat && !self.mod_terrain
    }
    /// Whether the far preview may draw the biome's trees: not on a superflat world with
    /// `features` off, whose chunks never have them.
    fn previews_vegetation(&self) -> bool {
        !self.generator.flat_without_features()
    }
    /// Whether a freshly generated chunk at `chunk` gets vanilla's creature packs
    /// (`spawnOriginalMobs`): the noise terrain's always (the settings may still turn them off,
    /// [`disable_mob_generation`](Self::disable_mob_generation)), a superflat world's never, and a
    /// mod's chunk generator's as it asks per chunk (`ChunkGenerator.vanilla_mobs_at`; a chunk it
    /// declines is vanilla's).
    pub fn spawns_original_mobs_at(&self, chunk: ChunkPos) -> bool {
        if self.flat {
            return false;
        }
        self.generator.mod_mobs_at(chunk).unwrap_or(true)
    }
    /// Generate the chunk `chunk` as the level's generator makes a new one (terrain, then
    /// decoration over its 3x3, which may spill into the ring but is not kept) and read it out as
    /// sections, bottom to top, touching nothing else. `seed` builds the level's noise pipeline
    /// again under another seed ([`OverworldGenerator::reseeded`]); None keeps the level's.
    pub fn generate_scratch(
        &self,
        chunk: [i32; 2],
        seed: Option<i64>,
    ) -> Result<Vec<ScratchSection>, ScratchError> {
        let generator = match seed.filter(|&seed| seed != self.seed) {
            None => self.generator.clone(),
            Some(seed) => {
                let mut cached = self.scratch_generator.lock().unwrap();
                match cached.as_ref() {
                    Some((have, generator)) if *have == seed => generator.clone(),
                    _ => {
                        let generator = self
                            .generator
                            .reseeded(seed)
                            .ok_or(ScratchError::SeedUnsupported)?
                            .map_err(|e| ScratchError::Failed(e.to_string()))?;
                        *cached = Some((seed, generator.clone()));
                        generator
                    }
                }
            }
        };
        let mut worker = generator.worker();
        // As the level's generator: with a chunk alias each neighbour is its stored chunk, and
        // the structures across an aliased edge are placed (`VanillaTerrain::decorate`).
        let alias = self.alias();
        worker.set_alias(alias.clone());
        let [cx, cz] = chunk;
        let mut ring = Vec::with_capacity(9);
        for dz in -1..=1 {
            for dx in -1..=1 {
                let mut proto = proto_at(&mut worker, &alias, (cx + dx, cz + dz))
                    .map_err(|e| ScratchError::Failed(e.to_string()))?;
                // As generation does: the level's shape goes on the terrain before decoration
                // reads it, and on the centre again over what decoration wrote.
                if let Some(shaper) = generator.chunk_shaper() {
                    proto.shape(&**shaper);
                }
                ring.push(proto);
            }
        }
        let mut ring: [_; 9] = ring.try_into().unwrap_or_else(|_| unreachable!());
        if alias.is_some() {
            place_across_edges(&mut worker, &mut ring, &alias);
        }
        worker
            .decorate(&mut ring)
            .map_err(|e| ScratchError::Failed(e.to_string()))?;
        if let Some(shaper) = generator.chunk_shaper() {
            ring[4].shape(&**shaper);
        }
        let centre = &ring[4];
        let (min_y, height) = (centre.terrain.min_y(), centre.terrain.height());
        let (x0, z0) = (cx * 16, cz * 16);
        Ok((0..height / 16)
            .map(|section| {
                let base = min_y + section * 16;
                let mut blocks = Vec::with_capacity(4096);
                for y in base..base + 16 {
                    for z in 0..16 {
                        for x in 0..16 {
                            blocks.push(centre.block(x0 + x, y, z0 + z));
                        }
                    }
                }
                let mut biomes = Vec::with_capacity(64);
                for qy in 0..4 {
                    for qz in 0..4 {
                        for qx in 0..4 {
                            biomes.push(
                                centre
                                    .biome_at(x0 + qx * 4, base + qy * 4, z0 + qz * 4)
                                    .to_owned(),
                            );
                        }
                    }
                }
                ScratchSection {
                    section_y: base >> 4,
                    blocks,
                    biomes,
                }
            })
            .collect())
    }
    /// `NoiseGeneratorSettings.disableMobGeneration`: whether the generator
    /// adds the creature packs of a freshly generated chunk. The End's preset
    /// is the one shipped setting that turns it on.
    pub fn disable_mob_generation(&self) -> bool {
        self.generator.disable_mob_generation()
    }
    /// The terrain around a generator, with the tables the client's chunks need.
    fn assemble(
        resources: TerrainResources<'_>,
        generator: OverworldGenerator,
        seed: i64,
        dimension: &str,
    ) -> crate::Result<Self> {
        let flat = generator.is_flat();
        let TerrainResources {
            data: _,
            dir,
            registry,
            biomes,
            item_data,
        } = resources;
        let biome_map = generator
            .data()
            .biome_names()
            .iter()
            .map(|name| biomes.id(name))
            .collect();
        if let Some((asked, kept)) = generator.noise_clamped() {
            log::warn!(
                "Horizon: {dimension}'s noise settings reach y {}..{}, past its build height; \
                 only y {}..{} generates",
                asked.min_y,
                asked.min_y + asked.height,
                kept.min_y,
                kept.min_y + kept.height
            );
        }
        let unsupported = generator.unsupported_features();
        if !unsupported.is_empty() {
            log::warn!(
                "Horizon: {} placed features cannot run and will be skipped",
                unsupported.len()
            );
            // Name them, so a pack's author can find what to fix; capped, so a broken pack can't flood the log.
            const NAMED: usize = 20;
            for (name, reason) in unsupported.iter().take(NAMED) {
                log::warn!("Horizon:   {name}: {reason}");
            }
            if unsupported.len() > NAMED {
                log::warn!("Horizon:   and {} more", unsupported.len() - NAMED);
            }
            if !dir.join("blocks/block-properties.nbt").exists() {
                log::warn!(
                    "Horizon: the worldgen bundle lacks the block behavior exports (worldgen/blocks/*.nbt); \
                     prepare again (the launcher, or horizon-prepare --prepare) to add them"
                );
            }
        }
        if let Some(root) = dir.parent() {
            crate::mobs::trial_spawner::load_registry(root);
        }
        let mut tick_blocks = Vec::with_capacity(registry.len());
        let mut tick_states = Vec::new();
        let mut block_entity_types = Vec::with_capacity(registry.len());
        let mut last: Option<&str> = None;
        let mut index = 0u32;
        for id in 0..registry.len() {
            let name = registry
                .state(horizon_world::registry::BlockStateId(id as u32))
                .map_or("", |s| s.name.as_str());
            if last.is_some_and(|l| l != name) {
                index += 1;
            }
            if last != Some(name) {
                tick_states.push(registry.default_state(name).map_or(id as u32, |s| s.0));
            }
            last = Some(name);
            tick_blocks.push(index);
            block_entity_types.push(crate::lan::chunks::block_entity_type(name));
        }
        Ok(Self {
            generator,
            biome_map,
            structure_mobs: Arc::new(StructureMobFinalizer::new(
                dir.parent().unwrap_or(dir).to_owned(),
                dimension,
                Arc::clone(item_data),
            )),
            query: std::sync::Mutex::new(None),
            tick_blocks,
            tick_states,
            block_entity_types,
            seed,
            referenced: Default::default(),
            saved_checked: Default::default(),
            map_search: Default::default(),
            map_warmup: Default::default(),
            reference_file: Default::default(),
            saved_references: Default::default(),
            dimension: dimension.to_owned(),
            last_proto: std::sync::atomic::AtomicU64::new(0),
            created: std::time::Instant::now(),
            flat,
            mod_terrain: false,
            alias: Default::default(),
            scratch_generator: Default::default(),
            ahead: None,
        })
    }
    /// The column the dimension's chunks hold (its build range's).
    fn layout(&self) -> ColumnLayout {
        let (min_y, height) = self.generator.level();
        ColumnLayout::of_level(min_y, height)
    }
    /// The difficulty (0 peaceful to 3 hard) and overworld clock structure
    /// mobs are finalized with.
    pub fn set_spawn_conditions(&self, difficulty: u8, day_time: i64) {
        self.structure_mobs.set_conditions(difficulty, day_time);
    }
    /// Publish this world's builtin generation to future structure finalizations.
    pub fn set_mob_maps(&self, snapshot: &Arc<crate::neoforge_mob_maps::NeoForgeMobMaps>) {
        self.structure_mobs.set_mob_maps(snapshot);
    }
    /// Publish this world's variant registries to future structure finalizations.
    pub fn set_spawn_registries(&self, registries: &Arc<crate::mobs::finalize::SpawnRegistries>) {
        self.structure_mobs.set_spawn_registries(registries);
    }
    /// Reads what generated mobs are finalized with on a thread of its own
    /// (`StructureMobFinalizer::load_behind`).
    pub fn load_structure_mobs_behind(&self) {
        self.structure_mobs.load_behind();
    }
    /// The random a chunk's generation steps draw from (`WorldGenRegion`).
    pub fn region_random(&self, cx: i32, cz: i32) -> Box<dyn PieceRandom> {
        self.generator.region_random(ChunkPos::new(cx, cz))
    }
    /// A mob chunk generation spawns, as the chunk saves it
    /// (`StructureMobFinalizer::spawn_generated`).
    pub fn spawn_generated(
        &self,
        kind: &str,
        position: horizon_core::geometry::Vec3,
        yaw: f32,
        biome: &str,
        random: &mut dyn PieceRandom,
        group: &mut Option<crate::mobs::finalize::Group>,
    ) -> Option<horizon_core::nbt::Compound> {
        self.structure_mobs
            .spawn_generated(kind, position, yaw, biome, random, group)
    }
    /// Only the generated range of a proto chunk (the Nether is 0..256)
    /// is copied into a column.
    fn generated_range(chunk: &ProtoChunk, out: &Chunk) -> (i32, i32) {
        (
            chunk.terrain.min_y().max(out.min_y()),
            (chunk.terrain.min_y() + chunk.terrain.height()).min(out.max_y()),
        )
    }
    /// A proto chunk's blocks alone as a column: what a light job reads of
    /// its neighbours.
    fn block_column(&self, chunk: &ProtoChunk) -> Chunk {
        let pos = chunk.position();
        let mut out = Chunk::with_layout(pos.x, pos.z, self.layout());
        let (bx, bz) = (pos.x * 16, pos.z * 16);
        let (lo, hi) = Self::generated_range(chunk, &out);
        let mut unpacked = None;
        for si in 0..out.sections.len() as i32 {
            let base = out.min_y() + si * 16;
            if base + 16 <= lo || base >= hi {
                continue;
            }
            let whole = base >= lo && base + 16 <= hi;
            if let Some(section) = whole.then(|| chunk.terrain.packed_section(base)).flatten() {
                let blocks = match section {
                    PackedSection::Uniform(state) => {
                        PalettedContainer::new(block_strategy(), state.0)
                    }
                    PackedSection::U4 { words, states } => {
                        let mut palette = [0; 16];
                        for (value, state) in palette.iter_mut().zip(states) {
                            *value = state.0;
                        }
                        let palette = &palette[..states.len().min(16)];
                        PalettedContainer::from_u4(block_strategy(), words, palette)
                    }
                };
                if blocks.single_value() != Some(0) {
                    Arc::make_mut(&mut out.sections[si as usize]).blocks = blocks;
                }
                continue;
            }
            let values = unpacked.get_or_insert_with(|| Box::new([0u32; 4096]));
            let mut any = false;
            // A whole generated section is read in one pass (it runs on the
            // server thread for every light view); a partly generated one
            // block by block.
            if whole && chunk.terrain.section_states(base, values) {
                any = values.iter().any(|&id| id != 0);
            } else {
                values.fill(0);
                for y in base.max(lo)..(base + 16).min(hi) {
                    for z in 0..16 {
                        for x in 0..16 {
                            let id = chunk.block(bx + x, y, bz + z).0;
                            values[((y & 15) << 8 | z << 4 | x) as usize] = id;
                            any |= id != 0;
                        }
                    }
                }
            }
            if any {
                Arc::make_mut(&mut out.sections[si as usize]).blocks = Section::from_blocks(values);
            }
        }
        out
    }
    /// A proto chunk's blocks, biomes, scheduled ticks and post-processing
    /// marks as a column.
    fn column(&self, chunk: &ProtoChunk) -> Chunk {
        let mut out = self.block_column(chunk);
        let pos = chunk.position();
        let (bx, bz) = (pos.x * 16, pos.z * 16);
        let (lo, hi) = Self::generated_range(chunk, &out);
        out.structure_refs = chunk
            .structures()
            .into_iter()
            .map(|(id, start, _, _)| (Arc::from(id), (start.x, start.z)))
            .collect();
        out.structure_starts = chunk.own_starts();
        // Ticks the features scheduled (leaves reshaped at a tree's edge,
        // fluids of lakes and springs) run once the chunk is live, as
        // LevelChunk takes over ProtoChunk's ticks.
        let block_ticks: Vec<_> = chunk
            .terrain
            .block_ticks()
            .pack(0)
            .iter()
            .filter_map(|t| {
                let kind = *self.tick_blocks.get(t.kind.0 as usize)?;
                Some(horizon_core::ticks::SavedTick {
                    kind: horizon_core::ticks::TickTypeId(kind),
                    ..*t
                })
            })
            .collect();
        let fluid_ticks = chunk.terrain.fluid_ticks().pack(0).to_vec();
        if !block_ticks.is_empty() || !fluid_ticks.is_empty() || !chunk.saved_root.is_empty() {
            let attachments = horizon_mod_runtime::attachments::attachment_compound(
                chunk
                    .saved_root
                    .get(&horizon_mod_runtime::attachments::ATTACHMENTS_KEY.into()),
            )
            .ok()
            .flatten()
            .map(|data| horizon_mod_runtime::attachments::Attachments::from_nbt(data.clone()))
            .unwrap_or_default();
            out.saved = Some(Arc::new(crate::save::ChunkExtras {
                block_ticks,
                fluid_ticks,
                root: chunk.saved_root.clone(),
                attachments,
                ..Default::default()
            }));
        }
        let base_section = chunk.terrain.min_y() >> 4;
        for (i, marks) in chunk.terrain.postprocessing().iter().enumerate() {
            let sy = (base_section + i as i32) * 16;
            for &packed in marks {
                let p = i32::from(packed);
                let y = sy + ((p >> 4) & 15);
                if (lo..hi).contains(&y) {
                    out.postprocess
                        .push([bx + (p & 15), y, bz + ((p >> 8) & 15)]);
                }
            }
        }
        let baked_min_y = chunk.terrain.min_y();
        let mut values = [0u32; 4096];
        for si in 0..out.sections.len() as i32 {
            let section_y = out.min_y() + si * 16;
            if section_y >= lo
                && section_y + 15 < hi
                && let Some(baked_si) = ((section_y - baked_min_y) >> 4).try_into().ok()
            {
                if let Some(id) = chunk.baked_biomes().uniform_section(baked_si) {
                    let mapped = u32::from(self.biome_map.get(id.0 as usize).copied().unwrap_or(0));
                    Arc::make_mut(&mut out.sections[si as usize]).biomes =
                        PalettedContainer::new(BLOCK_BIOME_STRATEGY, mapped);
                    continue;
                }
                if let Some((biomes, indices)) = chunk.baked_biomes().packed_section(baked_si) {
                    let palette: Vec<u32> = biomes
                        .iter()
                        .map(|id| {
                            u32::from(self.biome_map.get(id.0 as usize).copied().unwrap_or(0))
                        })
                        .collect();
                    Arc::make_mut(&mut out.sections[si as usize]).biomes =
                        PalettedContainer::from_packed_indices(
                            BLOCK_BIOME_STRATEGY,
                            indices,
                            &palette,
                        );
                    continue;
                }
                if let Some(baked_section) = chunk.baked_biomes().section(baked_si) {
                    for (value, id) in values.iter_mut().zip(baked_section) {
                        *value = u32::from(self.biome_map.get(id.0 as usize).copied().unwrap_or(0));
                    }
                    Arc::make_mut(&mut out.sections[si as usize]).biomes =
                        PalettedContainer::from_values(BLOCK_BIOME_STRATEGY, &values);
                    continue;
                }
            }
            for (j, value) in values.iter_mut().enumerate() {
                let x = j as i32 & 15;
                let z = j as i32 >> 4 & 15;
                let y = section_y + (j as i32 >> 8);
                let id = chunk
                    .baked_biomes()
                    .biome([bx + x, y.clamp(lo, hi - 1), bz + z]);
                *value = u32::from(self.biome_map.get(id.0 as usize).copied().unwrap_or(0));
            }
            Arc::make_mut(&mut out.sections[si as usize]).biomes =
                PalettedContainer::from_values(BLOCK_BIOME_STRATEGY, &values);
        }
        out
    }
    /// The structure starts owned by a chunk (cached by the generator).
    pub fn starts_at(
        &self,
        x: i32,
        z: i32,
    ) -> Vec<Arc<horizon_world::worldgen::structure::start::StructureStart>> {
        // The cache the building path reads first, without the query lock
        // or a worker checkout: spawning asks for the starts of the chunks
        // around its players every attempt, and they are held already.
        if let Some(cached) = self.cached_starts_at(x, z) {
            return cached;
        }
        let mut worker = self.query.lock().unwrap_or_else(|e| e.into_inner());
        let worker = worker.get_or_insert_with(|| self.generator.worker());
        worker.structure_starts(ChunkPos::new(x, z))
    }
    /// Install optional random-spread seed selection before workers run.
    pub fn set_spread_seed(
        &self,
        selector: std::sync::Arc<dyn horizon_world::worldgen::structure::start::SpreadSeed>,
    ) {
        self.generator.set_spread_seed(selector);
    }
    /// The structure starts a chunk owns when the generator holds them already, else None:
    /// nothing is read from the save and nothing is built.
    pub fn cached_starts_at(
        &self,
        x: i32,
        z: i32,
    ) -> Option<Vec<Arc<horizon_world::worldgen::structure::start::StructureStart>>> {
        self.generator.cached_structure_starts(ChunkPos::new(x, z))
    }
    /// `/place structure`: `Structure.generate` for `structure` in chunk
    /// `(x, z)`, whatever the chunk's structure sets place there.
    pub fn structure_start(
        &self,
        structure: &str,
        x: i32,
        z: i32,
    ) -> Option<Arc<horizon_world::worldgen::structure::start::StructureStart>> {
        let mut worker = self.query.lock().unwrap_or_else(|e| e.into_inner());
        let worker = worker.get_or_insert_with(|| self.generator.worker());
        worker.structure_start(structure, ChunkPos::new(x, z))
    }
    /// `/locate structure`: the nearest start of one of `names` within
    /// `radius` placement sectors of block `from`.
    pub fn locate(
        &self,
        names: &[String],
        from: [i32; 3],
        radius: i32,
    ) -> Option<(String, [i32; 3])> {
        let mut worker = self.generator.worker();
        worker.set_alias(self.alias());
        worker.locate(names, from, radius)
    }
    /// The chunks an older version saved, which new chunks blend with
    /// (`Blender.of`).
    pub fn set_old_world(&self, world: Arc<dyn horizon_world::worldgen::blending::OldWorld>) {
        self.generator.set_old_world(world);
    }
    /// Mix a server-side salt into placed-feature decoration seeding (`0` = vanilla).
    pub fn set_feature_seed_salt(&self, salt: i64) {
        self.generator.set_feature_seed_salt(salt);
    }
    /// The generator's resources, for what reads saved chunks the way it does.
    pub fn generator_data(&self) -> &Arc<GeneratorData> {
        self.generator.data()
    }
    /// `NoiseBasedChunkGenerator.addDebugScreenInfo`: F3's chunk generation facts at the feet.
    pub fn density_debug_facts(&self, feet: [i32; 3]) -> Vec<(String, String)> {
        self.generator.debug_density_facts(feet)
    }
    /// `BiomeSource.addDebugInfo`: F3's biome builder facts at the feet,
    /// for a multi-noise biome source; nothing for the others.
    pub fn climate_debug_facts(&self, feet: [i32; 3]) -> Vec<(String, String)> {
        self.generator.debug_climate_facts(feet)
    }
    /// On a reopened server a rare camp map can probe thousands of old
    /// records. Warm only the save cache, never starts or map references.
    pub fn warm_camp_maps(self: &Arc<Self>, save: &Arc<crate::save::SaveDir>, center: ChunkPos) {
        if save.backend().is_some() || self.flat || self.mod_terrain || self.alias().is_some() {
            return;
        }
        self.map_warmup.get_or_init(|| {
            let chunks = self.generator.camp_map_candidates(center);
            if chunks.is_empty() {
                return None;
            }
            let terrain = Arc::downgrade(self);
            let save = save.clone();
            horizon_guest_stack::builder()
                .name("Camp map reads".into())
                .spawn(move || {
                    horizon_threads::idle_current();
                    for chunk in chunks {
                        if terrain.strong_count() == 0 {
                            break;
                        }
                        save.warm_map_chunk(chunk);
                    }
                })
                .ok()
        });
    }

    /// `ChunkGenerator.findNearestMapStructure` for an exploration map: with
    /// `skip_known` (`skip_existing_chunks`) the nearest start no map pointed
    /// at yet, which then counts as pointed at (`StructureStart.addReference`,
    /// at most one: `getMaxReferences`).
    pub fn locate_for_map(
        &self,
        names: &[String],
        from: [i32; 3],
        radius: i32,
        skip_known: bool,
    ) -> Option<(String, [i32; 3])> {
        if !skip_known {
            return self.locate(names, from, radius);
        }
        let _search = self.map_search.lock().unwrap_or_else(|e| e.into_inner());
        let saved = self
            .saved_references
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        // The skip check locks per candidate: `locate_skipping` runs it here
        // on the calling thread, and a `dyn Fn` cannot carry a guard.
        let alias = self.alias();
        let mut worker = self.generator.worker();
        worker.set_alias(alias.clone());
        let found = worker.locate_skipping(names, from, radius, &|name, chunk| {
            // This session's references first: they grow as maps resolve.
            if self
                .referenced
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(name)
                .is_some_and(|chunks| chunks.contains(&(chunk.x, chunk.z)))
            {
                return true;
            }
            let mut checked = self.saved_checked.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(count) = checked
                .get(name)
                .and_then(|chunks| chunks.get(&(chunk.x, chunk.z)))
            {
                return *count > 0;
            }
            let count = saved.as_ref().map_or(0, |f| f(name, chunk.x, chunk.z));
            checked
                .entry(name.to_owned())
                .or_default()
                .insert((chunk.x, chunk.z), count);
            count > 0
        })?;
        self.referenced
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entry(found.0.clone())
            .or_default()
            // By the start's stored chunk, as the skip check asks; the map keeps the image found.
            .insert(alias.chunk(found.1[0] >> 4, found.1[2] >> 4));
        self.save_references();
        Some(found)
    }
    /// Where the starts maps pointed at are kept, and the ones kept there:
    /// vanilla keeps the count in each start's chunk (`references`), which a
    /// start nobody visited has no file for.
    pub fn set_reference_file(&self, path: std::path::PathBuf) {
        let mut referenced = self.referenced.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(list) = std::fs::read(&path)
            .ok()
            .and_then(|b| serde_json::from_slice::<Vec<(String, i32, i32)>>(&b).ok())
        {
            for (name, x, z) in list {
                referenced.entry(name).or_default().insert((x, z));
            }
        }
        *self
            .reference_file
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(path);
    }
    /// StructureCheck's `onStructureLoad` and `tryLoadFromStorage`: the
    /// references a chunk saved for its starts (a world saved by vanilla, or
    /// by an older run) count as known, besides the ones kept here.
    pub fn set_saved_references(&self, saved: SavedReferences) {
        *self
            .saved_references
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(saved);
    }
    fn save_references(&self) {
        let referenced = self.referenced.lock().unwrap_or_else(|e| e.into_inner());
        let guard = self
            .reference_file
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let Some(path) = guard.as_ref() else { return };
        let mut list: Vec<(String, i32, i32)> = Vec::new();
        for (name, chunks) in referenced.iter() {
            list.extend(chunks.iter().map(|&(x, z)| (name.clone(), x, z)));
        }
        list.sort();
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        // Written beside the file and renamed over it: a crash half way must
        // not leave truncated JSON, which loads as no references at all.
        let tmp = path.with_extension("json.tmp");
        let saved = serde_json::to_vec(&list)
            .map_err(std::io::Error::from)
            .and_then(|b| std::fs::write(&tmp, b))
            .and_then(|()| std::fs::rename(&tmp, path));
        if let Err(e) = saved {
            log::warn!("Horizon: could not save {}: {e}", path.display());
        }
    }
    /// `/locate biome`: `BiomeSource.findClosestBiome3d`.
    pub fn find_closest_biome(
        &self,
        search: &horizon_world::worldgen::generator::BiomeSearch<'_>,
    ) -> Option<(String, [i32; 3])> {
        let mut worker = self.query.lock().unwrap_or_else(|e| e.into_inner());
        let worker = worker.get_or_insert_with(|| self.generator.worker());
        worker.find_closest_biome(search)
    }
    /// `BiomeSource.getNoiseBiome` at quart positions, for places that may not
    /// be generated yet (`MapItem.renderBiomePreviewMap`).
    pub fn noise_biomes(&self, quarts: &[[i32; 3]]) -> Vec<Option<String>> {
        let mut worker = self.query.lock().unwrap_or_else(|e| e.into_inner());
        let worker = worker.get_or_insert_with(|| self.generator.worker());
        worker.noise_biomes(quarts)
    }
    /// `/place jigsaw`: `JigsawPlacement.addPieces`.
    pub fn jigsaw_pieces(
        &self,
        query: &horizon_world::worldgen::generator::JigsawQuery<'_>,
    ) -> Option<horizon_world::worldgen::generator::JigsawPieces> {
        let mut worker = self.query.lock().unwrap_or_else(|e| e.into_inner());
        let worker = worker.get_or_insert_with(|| self.generator.worker());
        worker.jigsaw_pieces(query)
    }
    /// NoiseBasedChunkGenerator.getOrigin: where the world spawn search starts.
    pub fn origin(&self) -> crate::Result<ChunkPos> {
        if let Some(origin) = self.ahead.as_ref().and_then(|ahead| ahead.origin()) {
            return Ok(origin);
        }
        Ok(self.generator.origin()?)
    }
    /// Concentric ring positions of a structure set (strongholds), searched
    /// for now if no chunk needed them yet. The game itself asks for the nearest one only.
    pub fn ring_positions(&self, set: &str) -> Option<Vec<ChunkPos>> {
        let mut worker = self.query.lock().unwrap_or_else(|e| e.into_inner());
        let worker = worker.get_or_insert_with(|| self.generator.worker());
        worker.ring_positions(set)
    }
    /// The concentric ring position of a structure set (strongholds) nearest to block `at`
    /// (x, z), searched for now if it isn't known yet.
    pub fn nearest_ring_position(&self, set: &str, at: [i32; 2]) -> Option<ChunkPos> {
        let mut worker = self.query.lock().unwrap_or_else(|e| e.into_inner());
        let worker = worker.get_or_insert_with(|| self.generator.worker());
        worker.nearest_ring_position(set, at)
    }
    /// Searches the concentric rings on a thread of their own, as vanilla's
    /// background executor does, once generation pauses for two seconds
    /// (at the latest a minute after the world opens) and in the idle
    /// class: on a laptop's few cores, sharing them with the first chunks,
    /// which don't need the rings, made those 3 s slower. An eye of ender
    /// thrown later finds the rings ready. Chunks can resolve individual
    /// searches in the meantime. Stop warming a world that has closed.
    pub fn search_rings_behind(self: &Arc<Self>) {
        const QUIET: u64 = 2_000;
        const LATEST: u64 = 60_000;
        let world = Arc::downgrade(self);
        let spawned = horizon_guest_stack::builder()
            .name("Ring search".into())
            .spawn(move || {
                horizon_threads::idle_current();
                loop {
                    std::thread::sleep(std::time::Duration::from_millis(500));
                    // The world closed: nothing to search for.
                    let Some(terrain) = world.upgrade() else {
                        return;
                    };
                    let now = terrain.elapsed_ms();
                    let last = terrain
                        .last_proto
                        .load(std::sync::atomic::Ordering::Relaxed);
                    if now >= LATEST || (last > 0 && now.saturating_sub(last) >= QUIET) {
                        let mut worker = terrain.generator.worker();
                        drop(terrain);
                        let _ = worker.ring_positions_while("minecraft:strongholds", &|| {
                            world.strong_count() != 0
                        });
                        return;
                    }
                }
            });
        if let Err(e) = spawned {
            log::warn!("ring search thread: {e}");
        }
    }
    fn elapsed_ms(&self) -> u64 {
        u64::try_from(self.created.elapsed().as_millis()).unwrap_or(u64::MAX)
    }
}
/// `overrides` with the content mods' biome modifiers over the packs' biomes
/// (`mod_content::biome_modifiers_over_packs`), for the worldgen bundle
/// `dir` of a content root, and those mods declared in code; `None` when its biomes stand as
/// they are.
pub fn biome_modifiers_over_packs(
    dir: &Path,
    overrides: &WorldgenOverrides,
) -> Option<WorldgenOverrides> {
    let root = dir.parent()?;
    // The modifiers code mods declared: they register after the content root is built.
    let declared: Vec<[String; 3]> = mod_api::__private::biome_modifier_declarations()
        .iter()
        .filter_map(|d| {
            let (mod_id, _) = d.id.split_once(':')?;
            Some([mod_id.to_owned(), d.file(), d.json()])
        })
        .collect();
    crate::mod_content::biome_modifiers_over_packs(root, overrides, &declared).unwrap_or_else(|e| {
        log::warn!("Horizon: biome modifiers over data packs: {e}");
        None
    })
}
/// A bundle directory, the data packs over it, and what loading them gave.
type SharedEntry = (std::path::PathBuf, WorldgenOverrides, Arc<GeneratorData>);
static SHARED_DATA: std::sync::Mutex<Vec<SharedEntry>> = std::sync::Mutex::new(Vec::new());
/// Bundles with data packs kept besides the plain ones: a world's dimensions
/// share one, and returning to a world finds it.
const SHARED_WITH_PACKS: usize = 2;
/// Let go of the bundles `shared_data` loaded: for a preload no world used
/// (game/world/world_loading.rs). A generator that holds one keeps it.
pub fn forget_shared_data() {
    SHARED_DATA
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clear();
}
fn shared_resource_data(
    resources: TerrainResources<'_>,
    overrides: &WorldgenOverrides,
) -> crate::Result<Arc<GeneratorData>> {
    match resources.data {
        Some(source) => shared_data_from(resources.dir, overrides, resources.registry, source),
        None => shared_data_with(resources.dir, overrides, resources.registry),
    }
}
/// Shared worldgen tables with lazy passive structure templates below world packs.
pub fn shared_data_from(
    dir: &Path,
    overrides: &WorldgenOverrides,
    registry: &BlockRegistry,
    source: &horizon_assets::resource_source::ResourceSource,
) -> crate::Result<Arc<GeneratorData>> {
    let mut resolved = overrides.clone();
    for name in source.list_under("data", &["structure"]) {
        if let Some((namespace, path)) = name
            .strip_prefix("data/")
            .and_then(|rest| rest.strip_suffix(".nbt"))
            .and_then(|rest| rest.split_once("/structure/"))
        {
            let id = format!("{namespace}:{path}");
            if !resolved.templates().contains_key(&id) {
                resolved.set_template(
                    id,
                    horizon_assets::resource_source::Resource::file(source.clone(), name),
                );
            }
        }
    }
    shared_data_with(dir, &resolved, registry)
}
/// The worldgen bundle at `dir`, loaded once and shared by every generator
/// and by live feature placement (sapling growth, bone meal).
pub fn shared_data(dir: &Path, registry: &BlockRegistry) -> crate::Result<Arc<GeneratorData>> {
    shared_data_with(dir, &WorldgenOverrides::default(), registry)
}
/// `shared_data` with a world's data packs over the bundle: loaded once for
/// each registry lifetime and set of packs' entries, the most recent few kept.
#[horizon_mod_api_macros::replaceable]
pub fn shared_data_with(
    dir: &Path,
    overrides: &WorldgenOverrides,
    registry: &BlockRegistry,
) -> crate::Result<Arc<GeneratorData>> {
    let mut cache = SHARED_DATA.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((_, _, data)) = cache.iter().find(|(path, o, data)| {
        path == dir && o == overrides && data.registry().same_installation(registry)
    }) {
        return Ok(data.clone());
    }
    // A preload must live until its world opens. Retire an older game's
    // preloads on the next installation. Its active generators own their Arcs.
    cache.retain(|(_, _, data)| data.registry().same_installation(registry));
    let _step = crate::spans::startup::step("worldgen.data");
    let started = std::time::Instant::now();
    let modified = biome_modifiers_over_packs(dir, overrides);
    let data = GeneratorData::load_with(dir, registry, modified.as_ref().unwrap_or(overrides))?;
    log::info!("Horizon: worldgen data loaded in {:?}", started.elapsed());
    for warning in data.warnings() {
        log::warn!("Horizon: data pack worldgen: {warning}");
    }
    if !overrides.is_empty()
        && cache.iter().filter(|e| !e.1.is_empty()).count() >= SHARED_WITH_PACKS
    {
        let oldest = cache.iter().position(|e| !e.1.is_empty());
        cache.remove(oldest.expect("counted"));
    }
    cache.push((dir.to_owned(), overrides.clone(), data.clone()));
    Ok(data)
}
impl VanillaTerrain {
    /// Give the generator its level's chunk alias: only stored chunks own structure starts, and a
    /// region across an aliased edge decorates with its neighbours at their aliases.
    pub fn set_alias(&self, alias: horizon_core::chunk_alias::LevelAlias) {
        if alias.is_some()
            && let Some(ahead) = &self.ahead
        {
            ahead.end();
        }
        *self.alias.write().unwrap_or_else(|e| e.into_inner()) = alias;
    }
    fn alias(&self) -> horizon_core::chunk_alias::LevelAlias {
        self.alias.read().unwrap_or_else(|e| e.into_inner()).clone()
    }
}

/// Chunk `key`'s proto chunk as the level generates it: with a chunk alias, its stored chunk's,
/// standing at `key` (a neighbour across an aliased edge is the stored chunk it names).
fn proto_at(
    worker: &mut GeneratorWorker,
    alias: &horizon_core::chunk_alias::LevelAlias,
    (x, z): (i32, i32),
) -> Result<ProtoChunk, horizon_world::worldgen::generator::GeneratorError> {
    let (sx, sz) = alias.chunk(x, z);
    let mut chunk = worker.generate_proto(ChunkPos::new(sx, sz))?;
    if (sx, sz) != (x, z) {
        chunk.shift_chunks([x - sx, z - sz]);
    }
    Ok(chunk)
}

/// With a chunk alias only stored chunks own structure starts, so a chunk beside an aliased edge
/// has the structures across it placed here: for each alias of it beside the stored chunks, the
/// region stands at that alias and the starts reaching it there go in (structure pieces only),
/// before the region decorates as usual.
fn place_across_edges(
    worker: &mut GeneratorWorker,
    region: &mut [ProtoChunk; 9],
    alias: &horizon_core::chunk_alias::LevelAlias,
) {
    let center = region[4].position();
    let mut images = Vec::new();
    alias.aliases_near(center.x, center.z, 8, |image| images.push(image));
    for (x, z) in images {
        let across = worker.structure_references(ChunkPos::new(x, z));
        if across.is_empty() {
            continue;
        }
        let shift = [x - center.x, z - center.z];
        for chunk in region.iter_mut() {
            chunk.shift_chunks(shift);
        }
        let own = region[4].replace_structure_starts(across.clone());
        worker.set_structures_only(true);
        if let Err(e) = worker.decorate(region) {
            log::warn!("Horizon: placing the structures across an aliased edge failed: {e}");
        }
        worker.set_structures_only(false);
        region[4].clear_decorated();
        region[4].replace_structure_starts(own);
        region[4].add_across_references(across);
        for chunk in region.iter_mut() {
            chunk.shift_chunks([-shift[0], -shift[1]]);
        }
    }
}

impl ChunkGenerator for VanillaTerrain {
    type Worker = GeneratorWorker;
    fn set_saved_starts(
        &self,
        source: Arc<horizon_world::worldgen::generator::SavedStructureStarts>,
    ) {
        self.generator.set_saved_starts(source);
    }
    fn worker(&self) -> GeneratorWorker {
        let mut worker = self.generator.worker();
        worker.set_structure_mobs(self.structure_mobs.clone());
        worker
    }
    fn lod_sampler(self: Arc<Self>) -> Box<dyn LodSampler> {
        if self.mod_terrain {
            return Box::new(NoFarGround);
        }
        Box::new(VanillaLodSampler::new(self))
    }
    fn idle(&self, worker: &mut GeneratorWorker) {
        worker.release();
    }
    fn all_idle(&self) {
        if let Some(ahead) = &self.ahead {
            ahead.all_idle();
        }
        self.generator.release_caches();
    }
    fn forget_kept_starts(&self) {
        if let Some(ahead) = &self.ahead {
            // Nobody came for them.
            ahead.end();
        }
        self.generator.forget_structure_starts();
    }
    fn forget_starts_of(&self, which: &dyn Fn(i32, i32) -> bool) {
        self.generator.forget_structure_starts_of(which);
    }
    fn forget_samples_of(&self, which: &dyn Fn(i32, i32) -> bool) {
        self.generator.forget_samples_of(which);
    }
    fn lod_surface(
        &self,
        worker: &mut GeneratorWorker,
        x: i32,
        z: i32,
    ) -> Option<crate::lod::Surface> {
        if self.mod_terrain {
            return None;
        }
        // A mod's shape is on the finished chunks, so it is on their surface too.
        let sample = worker.surface_sample(x, z)?;
        Some(self.client_surface(self.generator.shaped_surface(x, z, sample)?))
    }
    /// The structure starts a saved chunk references, as vanilla reads them
    /// with the chunk: read from the owning chunk's save (or regenerated for
    /// unsupported pieces) here, on the loading worker, into the
    /// generator's cache, rather than on the game thread the first time
    /// spawning or a mob asks which structures hold a position (a village
    /// start took 70 to 110 ms there, one tick each, after a world loaded).
    fn prepare_loaded(&self, worker: &mut GeneratorWorker, chunk: &Chunk) {
        let mut starts: Vec<(i32, i32)> = chunk.structure_refs.iter().map(|(_, at)| *at).collect();
        starts.sort_unstable();
        starts.dedup();
        for (x, z) in starts {
            worker.structure_starts(ChunkPos::new(x, z));
        }
    }
    fn proto(&self, worker: &mut GeneratorWorker, x: i32, z: i32) -> Proto {
        worker.set_alias(self.alias());
        self.last_proto.store(
            self.elapsed_ms().max(1),
            std::sync::atomic::Ordering::Relaxed,
        );
        let ahead = self.ahead.as_ref().and_then(|ahead| {
            ahead.end_if_old();
            ahead.take((x, z))
        });
        let made = match ahead {
            Some(chunk) => Ok(*chunk),
            None => worker.generate_proto(ChunkPos::new(x, z)),
        };
        match made {
            Ok(mut chunk) => {
                // A mod's shape goes on the terrain before anything reads it (far terrain samples
                // proto chunks) or decorates it; `finish` lays it again over what features wrote.
                if let Some(shaper) = self.generator.chunk_shaper() {
                    chunk.shape(&**shaper);
                }
                Box::new(VanillaProto::Ready(Box::new(ResidentProto {
                    terrain_chunk: chunk,
                    saved_biomes: None,
                    saved_noise_biomes: None,
                    stand_in: false,
                    old_structures: None,
                    item_registry: None,
                })))
            }
            Err(e) => {
                log::warn!("Horizon: generating chunk {x} {z} failed: {e}");
                Box::new(VanillaProto::Failed(x, z))
            }
        }
    }
    fn decorates(&self) -> bool {
        true
    }
    fn decorates_beside_final(&self) -> bool {
        true
    }
    /// A final chunk's proto chunk: terrain generated again with the final
    /// chunk's blocks over it, so that features read and write it as they do
    /// the chunks around it (`ChunkAccess` of a full chunk in the region).
    fn proto_beside_final(&self, worker: &mut GeneratorWorker, snapshot: &Chunk) -> Option<Proto> {
        let mut proto = self.proto(worker, snapshot.x, snapshot.z);
        self.restore_proto(
            &mut proto,
            SavedProto {
                column: snapshot.clone(),
                decorated: true,
                block_entities: Vec::new(),
                entities: Vec::new(),
                noise_biomes: None,
                retrogen: None,
                terrain_pending: false,
                item_registry: None,
            },
        );
        // ChunkStatusTasks.full / SerializableChunkData.read: a full chunk stands in
        // the region as ImposterProtoChunk(chunk, false).
        if let Some(VanillaProto::Ready(chunk)) = proto.downcast_mut::<VanillaProto>() {
            chunk.set_full();
            chunk.stand_in = snapshot.stand_in;
        }
        Some(proto)
    }
    fn final_writes(&self, snapshot: &Chunk, proto: &Proto) -> Vec<([i32; 3], u32)> {
        let Some(VanillaProto::Ready(chunk)) = proto.downcast_ref::<VanillaProto>() else {
            return Vec::new();
        };
        let (bx, bz) = (snapshot.x * 16, snapshot.z * 16);
        let (lo, hi) = (
            chunk.terrain.min_y().max(snapshot.min_y()),
            (chunk.terrain.min_y() + chunk.terrain.height()).min(snapshot.max_y()),
        );
        // The finished chunk was shaped in `finish`; what decoration wrote into it since (an ore
        // vein reaching over) is shaped again, so it can't undo the shape: each column's runs,
        // later ones over earlier ones. Only cells decoration changed are shaped: a cell it left
        // as the snapshot has it (a block a player mined, say) stays as it is.
        let mut shaped: Vec<Vec<(i32, i32, u32)>> = vec![Vec::new(); 256];
        if let Some(shaper) = self.generator.chunk_shaper() {
            let registry = chunk.data().registry();
            shaper.shape(snapshot.x, snapshot.z, &mut |run| {
                let (x, z) = (run.x - bx, run.z - bz);
                let Some(state) = registry.default_state(run.block) else {
                    return;
                };
                if (0..16).contains(&x) && (0..16).contains(&z) {
                    let top = (i64::from(run.y) + i64::from(run.height)).min(i64::from(i32::MAX));
                    shaped[(z * 16 + x) as usize].push((run.y, top as i32, state.0));
                }
            });
        }
        let mut writes = Vec::new();
        for y in lo..hi {
            for z in 0..16 {
                for x in 0..16 {
                    let decorated = chunk.block(bx + x, y, bz + z).0;
                    let was = snapshot.get(x, y, z);
                    if decorated == was {
                        continue;
                    }
                    let runs = &shaped[(z * 16 + x) as usize];
                    let state = runs
                        .iter()
                        .rev()
                        .find(|(bottom, top, _)| (*bottom..*top).contains(&y))
                        .map_or(decorated, |run| run.2);
                    if state != was {
                        writes.push(([bx + x, y, bz + z], state));
                    }
                }
            }
        }
        writes
    }
    fn final_block_entities(
        &self,
        entries: &[(&Proto, &[([i32; 3], u32)])],
    ) -> Vec<((i32, i32, i32), crate::chunk::block_entity::BlockEntity)> {
        if !entries.iter().any(|(proto, _)| {
            matches!(proto.downcast_ref::<VanillaProto>(), Some(VanillaProto::Ready(chunk)) if !chunk.block_entities.is_empty())
        }) {
            return Vec::new();
        }
        entries
            .iter()
            .flat_map(|(proto, writes)| {
                let Some(VanillaProto::Ready(chunk)) = proto.downcast_ref::<VanillaProto>() else {
                    return Vec::new();
                };
                let (made, _) = crate::structure_blocks::block_entities(chunk);
                made.into_iter()
                    .filter(|((x, y, z), _)| writes.iter().any(|(p, _)| *p == [*x, *y, *z]))
                    .collect()
            })
            .collect()
    }
    fn decorate(&self, worker: &mut GeneratorWorker, region: &mut [Proto; 9]) {
        let taken: Vec<Box<VanillaProto>> = region
            .iter_mut()
            .map(|p| {
                std::mem::replace(p, Box::new(()))
                    .downcast::<VanillaProto>()
                    .expect("vanilla proto")
            })
            .collect();
        let all_ready = taken.iter().all(|p| matches!(**p, VanillaProto::Ready(_)));
        if all_ready {
            let stand_ins: Vec<bool> = taken
                .iter()
                .map(|p| matches!(&**p, VanillaProto::Ready(c) if c.stand_in))
                .collect();
            let values: Vec<_> = taken
                .into_iter()
                .map(|p| match *p {
                    VanillaProto::Ready(c) => (
                        c.terrain_chunk,
                        c.saved_biomes,
                        c.saved_noise_biomes,
                        c.old_structures,
                        c.item_registry,
                    ),
                    VanillaProto::Failed(..) => unreachable!(),
                })
                .collect();
            let (mut chunks, mut saved_biomes, mut saved_noise_biomes) =
                (Vec::new(), Vec::new(), Vec::new());
            let (mut old_structures, mut item_registries) = (Vec::new(), Vec::new());
            for (chunk, biomes, noise, old, items) in values {
                old_structures.push(old);
                item_registries.push(items);
                chunks.push(chunk);
                saved_biomes.push(biomes);
                saved_noise_biomes.push(noise);
            }
            let mut array: [ProtoChunk; 9] = match chunks.try_into() {
                Ok(a) => a,
                Err(_) => unreachable!(),
            };
            // Across an aliased edge a neighbour is its stored chunk: it stands at its alias's
            // position while the region decorates, then goes back with what was placed.
            let center = array[4].position();
            let shifts: [[i32; 2]; 9] = std::array::from_fn(|i| {
                let pos = array[i].position();
                let i = i as i32;
                [center.x + i % 3 - 1 - pos.x, center.z + i / 3 - 1 - pos.z]
            });
            for (chunk, &shift) in array.iter_mut().zip(&shifts) {
                chunk.shift_chunks(shift);
            }
            let alias = self.alias();
            worker.set_alias(alias.clone());
            if alias.is_some() {
                place_across_edges(worker, &mut array, &alias);
            }
            if let Err(e) = worker.decorate(&mut array) {
                log::warn!("Horizon: decorating chunk failed: {e}");
            }
            for (chunk, &[dx, dz]) in array.iter_mut().zip(&shifts) {
                chunk.shift_chunks([-dx, -dz]);
            }
            for (
                (((((slot, chunk), saved_biomes), saved_noise_biomes), stand_in), old_structures),
                items,
            ) in region
                .iter_mut()
                .zip(array)
                .zip(saved_biomes)
                .zip(saved_noise_biomes)
                .zip(stand_ins)
                .zip(old_structures)
                .zip(item_registries)
            {
                *slot = Box::new(VanillaProto::Ready(Box::new(ResidentProto {
                    terrain_chunk: chunk,
                    saved_biomes,
                    saved_noise_biomes,
                    stand_in,
                    old_structures,
                    item_registry: items,
                })));
            }
        } else {
            for (slot, p) in region.iter_mut().zip(taken) {
                *slot = p;
            }
        }
    }
    fn is_decorated(&self, proto: &Proto) -> bool {
        matches!(proto.downcast_ref::<VanillaProto>(), Some(VanillaProto::Ready(c)) if c.is_decorated())
    }
    /// A chunk whose generation threw (`proto`): the streamer keeps the column
    /// ungenerated and asks for it again rather than writing an empty one.
    fn generated(&self, proto: &Proto) -> bool {
        matches!(
            proto.downcast_ref::<VanillaProto>(),
            Some(VanillaProto::Ready(_))
        )
    }
    fn proto_status(&self, proto: &Proto) -> Option<horizon_world::chunk_status::ChunkStatus> {
        let VanillaProto::Ready(chunk) = proto.downcast_ref::<VanillaProto>()? else {
            return None;
        };
        Some(if chunk.is_decorated() {
            horizon_world::chunk_status::ChunkStatus::Features
        } else {
            horizon_world::chunk_status::ChunkStatus::Terrain
        })
    }
    fn proto_block(&self, proto: &Proto, [x, y, z]: [i32; 3]) -> Option<u32> {
        let VanillaProto::Ready(chunk) = proto.downcast_ref::<VanillaProto>()? else {
            return None;
        };
        let position = chunk.position();
        if x.div_euclid(16) != position.x
            || z.div_euclid(16) != position.z
            || y < chunk.terrain.min_y()
            || y >= chunk.terrain.min_y() + chunk.terrain.height()
        {
            return None;
        }
        Some(chunk.block(x, y, z).0)
    }
    fn light_view(&self, proto: &Proto) -> Option<Chunk> {
        match proto.downcast_ref::<VanillaProto>() {
            Some(VanillaProto::Ready(chunk)) => Some(self.block_column(chunk)),
            _ => None,
        }
    }
    fn cache_census(&self) -> Vec<(&'static str, usize, Option<usize>)> {
        let c = self.generator.cache_census();
        vec![
            ("biome_chunks", c.biome_chunks, Some(c.biome_bytes)),
            ("carver_biomes", c.carver_entries, None),
            ("start_chunks", c.start_chunks, None),
            ("start_lists", c.start_lists, None),
        ]
    }
    fn proto_heap_bytes(&self, proto: &Proto) -> ([usize; 6], [usize; 16]) {
        match proto.downcast_ref::<VanillaProto>() {
            Some(VanillaProto::Ready(chunk)) => (chunk.heap_bytes(), chunk.terrain.storage_bits()),
            _ => ([0; 6], [0; 16]),
        }
    }
    fn non_air_sections(&self, proto: &Proto) -> Option<crate::section_mask::SectionMask> {
        let Some(VanillaProto::Ready(chunk)) = proto.downcast_ref::<VanillaProto>() else {
            return None;
        };
        // The proto's sections from its own minimum Y; the column's from the
        // layout's.
        let layout = self.layout();
        let below = (chunk.terrain.min_y() - layout.min_y()) >> 4;
        let mut mask = crate::section_mask::SectionMask::EMPTY;
        for i in chunk.terrain.filled_sections() {
            if let Ok(i) = usize::try_from(i as i32 + below)
                && i < layout.sections()
            {
                mask.insert(i);
            }
        }
        Some(mask)
    }
    fn saved_proto(&self, proto: &Proto) -> Option<SavedProto> {
        let Some(VanillaProto::Ready(chunk)) = proto.downcast_ref::<VanillaProto>() else {
            return None;
        };
        let block_entities = chunk
            .block_entities
            .iter()
            .map(|(pos, nbt)| {
                let mut nbt = nbt.clone();
                // Placed data can lack its type (a brushable block's loot table
                // alone); vanilla saves every pending block entity with its id,
                // and skips one without when the chunk finishes.
                if let Some(id) =
                    crate::lan::chunks::block_entity_type(chunk.block_name(pos[0], pos[1], pos[2]))
                {
                    nbt.insert("id".into(), Tag::String(id.into()));
                }
                for (key, v) in ["x", "y", "z"].into_iter().zip(pos) {
                    nbt.insert(key.into(), Tag::Int(*v));
                }
                Tag::Compound(nbt)
            })
            .collect();
        Some(SavedProto {
            column: chunk.column(self),
            decorated: chunk.is_decorated(),
            block_entities,
            entities: chunk.entities.iter().cloned().map(Tag::Compound).collect(),
            noise_biomes: Some(chunk.saved_noise_biomes.clone().unwrap_or_else(|| {
                chunk
                    .noise_biome_sections()
                    .map(|values| {
                        let values = values.map(|id| {
                            u32::from(self.biome_map.get(id.0 as usize).copied().unwrap_or(0))
                        });
                        PalettedContainer::from_values(BIOME_STRATEGY, &values)
                    })
                    .collect()
            })),
            retrogen: chunk.terrain.below_zero_retrogen().cloned(),
            // A restored chunk has had its terrain step.
            terrain_pending: false,
            item_registry: chunk.item_registry.clone(),
        })
    }
    fn resume_proto(&self, worker: &mut GeneratorWorker, saved: &SavedProto) -> Option<Proto> {
        // A mod's shape is laid on new terrain.
        // A record must cover the level and hold the tick lists, which generation would else keep.
        let column = &saved.column;
        if self.generator.chunk_shaper().is_some() || column.saved.is_none() {
            return None;
        }
        worker.set_alias(self.alias());
        self.last_proto.store(
            self.elapsed_ms().max(1),
            std::sync::atomic::Ordering::Relaxed,
        );
        let pos = ChunkPos::new(column.x, column.z);
        // An upgrading chunk saved before its terrain step still needs what lies below y 0.
        let terrain_chunk = match saved.retrogen.as_ref().filter(|_| saved.terrain_pending) {
            Some(retrogen) => {
                let biomes = saved.noise_biomes.as_deref().unwrap_or_default();
                worker.upgrade_proto(pos, retrogen.clone(), self.generator_biomes(biomes))
            }
            None => worker.resume_proto(pos),
        }
        .ok()?;
        let terrain = &terrain_chunk.terrain;
        if column.min_y() > terrain.min_y() || column.max_y() < terrain.min_y() + terrain.height() {
            return None;
        }
        Some(Box::new(VanillaProto::Ready(Box::new(ResidentProto {
            terrain_chunk,
            saved_biomes: None,
            saved_noise_biomes: None,
            stand_in: false,
            old_structures: None,
            item_registry: None,
        }))))
    }
    fn mark_stand_in(&self, proto: &mut Proto) {
        if let Some(VanillaProto::Ready(chunk)) = proto.downcast_mut::<VanillaProto>() {
            chunk.stand_in = true;
        }
    }
    /// Restore saved blocks, biome cells and decoration state. Structure lookups
    /// use the current generator; completed Features decoration stays done.
    fn restore_proto(&self, proto: &mut Proto, saved: SavedProto) {
        let Some(VanillaProto::Ready(chunk)) = proto.downcast_mut::<VanillaProto>() else {
            return;
        };
        let SavedProto {
            column,
            decorated,
            block_entities,
            entities,
            noise_biomes,
            retrogen,
            terrain_pending,
            item_registry,
        } = saved;
        chunk.item_registry = item_registry;
        let column = &column;
        // SaveDir already baked biome-only upgrades. A chunk still to get its terrain below
        // y 0 has no block biomes yet: its noise biomes were resolved while generating. Until
        // an upgrading chunk is decorated they are baked again there, beside its neighbours.
        if !terrain_pending && (retrogen.is_none() || decorated) {
            chunk.saved_biomes = Some(SavedBiomeCells::capture(column));
        }
        // `blending_data` marks an old chunk whose retrogen already finished, at its target,
        // before it was decorated: its saved structures still stand.
        let upgraded = retrogen.is_some()
            || (column.saved.as_deref())
                .is_some_and(|extras| extras.root.contains_key(&"blending_data".into()));
        chunk.old_structures = upgraded.then(|| column.structure_refs.clone());
        chunk.terrain.set_below_zero_retrogen(retrogen.clone());
        if !terrain_pending
            && let Some(noise_biomes) = noise_biomes
            && !noise_biomes_saved_too_high(
                &noise_biomes,
                usize::try_from((chunk.terrain.min_y() - column.min_y()) >> 4).unwrap_or(0),
                |i, [x, y, z]| {
                    let floor = chunk.terrain.min_y() + i as i32 * 16;
                    u32::from(column.biome(x, floor + y, z))
                },
                || self.generated_noise_biomes(chunk),
            )
        {
            let sections = self
                .generator_biomes(&noise_biomes)
                .iter()
                .zip(chunk.noise_biome_sections())
                .map(|(saved, generated)| std::array::from_fn(|i| saved[i].unwrap_or(generated[i])))
                .collect();
            chunk.replace_noise_biomes(sections);
            chunk.saved_noise_biomes = Some(noise_biomes);
        }
        let (bx, bz) = (column.x * 16, column.z * 16);
        // Below y 0 a pending upgrade keeps the new terrain under the old, all-air sections.
        let (lo, hi) = (
            chunk
                .terrain
                .min_y()
                .max(column.min_y())
                .max(if terrain_pending { 0 } else { i32::MIN }),
            (chunk.terrain.min_y() + chunk.terrain.height()).min(column.max_y()),
        );
        let mut states = [0u32; 4096];
        for (section, bottom) in column.sections.iter().zip((column.min_y()..).step_by(16)) {
            let whole = bottom >= lo && bottom + 16 <= hi;
            if whole {
                section.unpack(&mut states);
                if chunk.terrain.fill_air_section(bottom, &states) {
                    continue;
                }
            }
            // Over generated terrain, or a section the level only covers in part.
            for y in bottom.max(lo)..(bottom + 16).min(hi) {
                for z in 0..16 {
                    for x in 0..16 {
                        let state = column.block(x, y, z);
                        if chunk.block(bx + x, y, bz + z) != state {
                            let _ = chunk.terrain.set_block_raw(bx + x, y, bz + z, state);
                        }
                    }
                }
            }
        }
        // `ChunkStatusTasks.buildTerrain` after the terrain: the old bedrock floor becomes
        // deepslate, then the columns that had none are emptied below y 0.
        if terrain_pending && let Some(retrogen) = &retrogen {
            if let Err(e) = BelowZeroRetrogen::replace_old_bedrock(&mut chunk.terrain)
                .and_then(|()| retrogen.apply_bedrock_mask(&mut chunk.terrain))
            {
                log::warn!("Horizon: upgrading chunk {} {}: {e:?}", column.x, column.z);
            }
            chunk
                .terrain
                .update_retro_gen_status(horizon_world::chunk_status::ChunkStatus::Terrain);
        }
        if decorated {
            chunk
                .terrain
                .set_generation_stage(PreLightChunkStage::Features);
            chunk.set_decorated();
            // `ChunkStep.completeChunkGeneration`: an upgrade that ends at features is done.
            chunk
                .terrain
                .update_retro_gen_status(horizon_world::chunk_status::ChunkStatus::Features);
        }
        // Heightmaps follow the blocks (ProtoChunk primes missing ones on read).
        let stage = chunk.terrain.generation_stage().heightmaps();
        let kinds: Vec<HeightmapType> = HeightmapType::ALL
            .into_iter()
            .filter(|&k| chunk.terrain.heightmap(k).is_some() || stage.contains(&k))
            .collect();
        let _ = chunk.terrain.prime_heightmaps(&kinds);
        let ticks = |ticks: &[SavedTick], kind: &dyn Fn(u32) -> Option<u32>| {
            ProtoChunkTicks::from_saved(ticks.iter().filter_map(|t| {
                Some(SavedTick {
                    kind: TickTypeId(kind(t.kind.0)?),
                    ..*t
                })
            }))
        };
        chunk.saved_root = column
            .saved
            .as_deref()
            .map_or_else(Default::default, |e| e.root.clone());
        if let Some(extras) = column.saved.as_deref() {
            *chunk.terrain.block_ticks_mut() = ticks(&extras.block_ticks, &|k| {
                self.tick_states.get(k as usize).copied()
            });
            *chunk.terrain.fluid_ticks_mut() = ticks(&extras.fluid_ticks, &Some);
        }
        // A pending upgrade keeps the marks of the terrain just generated.
        if !terrain_pending {
            chunk.terrain.clear_postprocessing();
        }
        for &[x, y, z] in &column.postprocess {
            chunk.terrain.mark_postprocessing(x, y, z);
        }
        chunk.block_entities = block_entities
            .into_iter()
            .filter_map(|tag| {
                let Tag::Compound(mut nbt) = tag else {
                    return None;
                };
                let mut coordinate = |key: &str| match nbt.remove(&key.into()) {
                    Some(Tag::Int(v)) => Some(v),
                    _ => None,
                };
                let pos = [coordinate("x")?, coordinate("y")?, coordinate("z")?];
                Some((pos, nbt))
            })
            .collect();
        chunk.entities = entities
            .into_iter()
            .filter_map(|tag| match tag {
                Tag::Compound(nbt) => Some(nbt),
                _ => None,
            })
            .collect();
    }
    fn finish(&self, proto: Proto) -> Chunk {
        let proto = proto.downcast::<VanillaProto>().expect("vanilla proto");
        let mut chunk = match *proto {
            VanillaProto::Ready(c) => c,
            // Unreachable since failed proto chunks stopped reaching a finish
            // job (`ChunkGenerator::generated`): the empty column this makes is
            // what used to be saved for a chunk whose generation failed. Kept as
            // the last resort of a generator bound to this method alone.
            VanillaProto::Failed(x, z) => return Chunk::with_layout(x, z, self.layout()),
        };
        // A mod's shape goes on before the chunk is lit, saved or sent: nobody sees it without.
        // Not over a chunk from before an upgrade, whose blocks are the player's.
        if let Some(shaper) = self.generator.chunk_shaper()
            && chunk.old_structures.is_none()
        {
            chunk.shape(&**shaper);
        }
        let mut out = chunk.column(self);
        let had_saved = out.saved.is_some();
        let mut extras = out
            .saved
            .take()
            .map(Arc::unwrap_or_clone)
            .unwrap_or_default();
        if let Some(registry) = chunk.item_registry.take() {
            let mut pending = std::mem::take(&mut chunk.block_entities);
            for ([x, y, z], nbt) in &mut pending {
                // One that does not decode, or is packed, is kept as saved.
                let block = chunk.block_name(*x, *y, *z);
                if crate::structure_blocks::generated_block_entity(block, nbt).is_none() {
                    continue;
                }
                let mut record = Tag::Compound(std::mem::take(nbt));
                if !crate::entity_nbt::flag(&record, "keepPacked") {
                    drop_undecodable(&mut record, &registry);
                }
                if let Tag::Compound(record) = record {
                    *nbt = record;
                }
            }
            chunk.block_entities = pending;
        }
        out.block_entities = crate::structure_blocks::promote(
            &chunk.block_entities,
            |x, y, z| chunk.block_name(x, y, z),
            &mut out.block_names,
            &mut extras,
        );
        add_default_block_entities(
            &self.block_entity_types,
            &mut out,
            &mut extras.block_entities,
        );
        if had_saved
            || !extras.block_entities.is_empty()
            || !extras.block_entity_sources.is_empty()
            || !extras.pending_loot.is_empty()
        {
            out.saved = Some(Arc::new(extras));
        }
        let entities = std::mem::take(&mut chunk.entities);
        // Chest minecarts keep their loot table until first inventory access.
        out.entities = entities
            .into_iter()
            .map(horizon_core::nbt::Tag::Compound)
            .collect();
        for s in &mut out.sections {
            Arc::make_mut(s).compact();
        }
        // `fresh` is what gets the chunk saved; only the mobs are left out while upgrading.
        out.fresh = true;
        // An upgrade that ends with the light is over by then (`ProtoChunk.updateRetroGenStatus`).
        out.no_original_mobs = (chunk.terrain.below_zero_retrogen()).is_some_and(|data| {
            data.next_status(horizon_world::chunk_status::ChunkStatus::Light) < data.target_status()
        });
        out
    }
}

#[cfg(test)]
mod default_block_entity_tests {
    use super::*;

    #[test]
    fn a_moving_piston_block_gets_no_blank_block_entity() {
        let mut out = Chunk::empty(0, 0);
        out.set(1, 0, 1, 1);
        let mut raw = vec![];
        add_default_block_entities(&[None, Some("minecraft:piston")], &mut out, &mut raw);
        assert!(out.block_entities.is_empty() && raw.is_empty());
    }

    #[test]
    fn generated_blocks_get_their_block_entities() {
        let mut out = Chunk::empty(-2, 3);
        out.set(4, -40, 9, 7);
        out.set(5, -40, 9, 6);
        let mut kinds = vec![None; 8];
        kinds[6] = Some("minecraft:ender_chest");
        kinds[7] = Some("minecraft:sculk_sensor");
        let mut raw = vec![];
        add_default_block_entities(&kinds, &mut out, &mut raw);
        // Both are modelled now: an ender chest's `EnderChestBlock.newBlockEntity` is
        // an entity, so a generated one reads back like a placed chest.
        assert!(matches!(
            out.block_entities[..],
            [
                ((-28, -40, 57), crate::containers::BlockEntity::Sculk(_)),
                ((-27, -40, 57), crate::containers::BlockEntity::Chest(_))
            ]
        ));
        assert!(raw.is_empty());
        add_default_block_entities(&kinds, &mut out, &mut raw);
        assert_eq!(
            (out.block_entities.len(), raw.len()),
            (2, 0),
            "a placed block entity is kept, not doubled"
        );
    }
}

#[cfg(test)]
mod ahead_tests;
#[cfg(test)]
mod resume_tests;
#[cfg(test)]
mod saved_biome_tests;
