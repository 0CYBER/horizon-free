//! Native worker adapters for API-owned structure behaviours.
use super::native_worldgen::WorkerResources;
use horizon_core::{
    bounding_box::BoundingBox,
    nbt::{Compound, Tag},
    random::{LegacyRandom, WorldgenRandom},
};
use horizon_world::worldgen::{
    placement::PlacementQueryError,
    structure::{
        jigsaw::{JigsawConfig, PoolElementCodec, PoolElementTypes},
        legacy::PieceRandom,
        mod_types::ModStructureType,
        start::JigsawGeneration,
    },
};
use mod_api::{
    BiomeId, ChunkPos, GenerationContext, HeightmapType, NoiseBlock, NoiseColumn, PieceContext,
    StructurePiece, StructureRandom, StructureType,
};
use mod_api::{BlockKey, BlockMetadata, BlockState};
use std::sync::Arc;

pub(super) fn engine_heightmap(kind: HeightmapType) -> horizon_world::heightmap::HeightmapType {
    use horizon_world::heightmap::HeightmapType as Engine;
    match kind {
        HeightmapType::WorldSurfaceWg => Engine::WorldSurfaceWg,
        HeightmapType::WorldSurface => Engine::WorldSurface,
        HeightmapType::OceanFloorWg => Engine::OceanFloorWg,
        HeightmapType::OceanFloor => Engine::OceanFloor,
        HeightmapType::MotionBlocking => Engine::MotionBlocking,
        HeightmapType::MotionBlockingNoLeaves => Engine::MotionBlockingNoLeaves,
        _ => Engine::WorldSurfaceWg,
    }
}

struct Column(NoiseColumn);
impl horizon_world::worldgen::structure::start::NoiseColumnTarget for Column {
    fn resize(&mut self, min: i32, height: usize) {
        self.0.min = min;
        self.0.blocks.clear();
        self.0.blocks.resize(height, NoiseBlock::Air);
    }
    fn set(&mut self, index: usize, block: horizon_world::worldgen::structure::start::NoiseBlock) {
        use horizon_world::worldgen::structure::start::NoiseBlock as Engine;
        self.0.blocks[index] = match block {
            Engine::Air => NoiseBlock::Air,
            Engine::Water => NoiseBlock::Water,
            Engine::Lava => NoiseBlock::Lava,
            Engine::Solid => NoiseBlock::Solid,
            Engine::Other => NoiseBlock::Other,
        };
    }
}

/// The engine's piece random, as a [`StructureRandom`].
struct Draws<'a>(&'a mut dyn PieceRandom);
impl StructureRandom for Draws<'_> {
    fn next_int_bound(&mut self, bound: i32) -> i32 {
        self.0.int(bound)
    }
    fn next_long(&mut self) -> i64 {
        self.0.long()
    }
    fn next_float(&mut self) -> f32 {
        self.0.float()
    }
    fn next_double(&mut self) -> f64 {
        self.0.double()
    }
    fn next_boolean(&mut self) -> bool {
        self.0.boolean()
    }
}

/// The engine's start, as a [`GenerationContext`].
struct Start<'a> {
    inner: &'a mut dyn horizon_world::worldgen::structure::start::StartContext,
    generation: JigsawGeneration<'a>,
    random: Draws<'a>,
    chunk: ChunkPos,
    config: &'a Arc<Tag>,
    worker: &'a WorkerResources,
}

impl GenerationContext for Start<'_> {
    fn metadata(&self) -> &dyn BlockMetadata {
        self.worker.metadata.as_ref()
    }
    fn chunk(&self) -> ChunkPos {
        self.chunk
    }
    fn seed(&self) -> i64 {
        self.inner.seed()
    }
    fn sea_level(&self) -> i32 {
        self.inner.sea_level()
    }
    fn min_y(&self) -> i32 {
        self.inner.min_y()
    }
    fn max_y(&self) -> i32 {
        self.inner.max_y()
    }
    fn random(&mut self) -> &mut dyn StructureRandom {
        &mut self.random
    }
    fn base_height(&mut self, x: i32, z: i32, kind: HeightmapType) -> i32 {
        self.inner.base_height(x, z, engine_heightmap(kind))
    }
    fn base_columns(&mut self, x: i32, z: i32, kinds: &[HeightmapType]) -> Vec<Vec<bool>> {
        self.inner
            .base_columns_by(x, z, kinds.len(), &|index| engine_heightmap(kinds[index]))
    }
    fn noise_column(&mut self, x: i32, z: i32) -> NoiseColumn {
        let mut column = Column(NoiseColumn::default());
        self.inner.noise_column_into(x, z, &mut column);
        column.0
    }
    fn noise_biome(&mut self, quart: [i32; 3]) -> BiomeId {
        mod_api::__private::biome_id(self.inner.noise_biome(quart).0)
    }
    fn column_has_valid_biome(&mut self, x: i32, z: i32, min_y: i32, max_y: i32) -> bool {
        self.inner.column_has_valid_biome(x, z, min_y, max_y)
    }
    fn config(&self) -> Arc<Tag> {
        self.config.clone()
    }
    fn assemble_jigsaw(&mut self, settings: &mod_api::JigsawSettings) -> Option<[i32; 3]> {
        let aliases = settings.aliases.iter().cloned().collect();
        let config = JigsawConfig {
            start_pool: &settings.start_pool,
            start_jigsaw: settings.start_jigsaw.as_deref(),
            max_depth: settings.max_depth,
            use_expansion_hack: settings.use_expansion_hack,
            project_to: settings.project_to.map(engine_heightmap),
            max_distance: settings.max_distance,
            aliases: &aliases,
            padding: settings.padding,
            waterlogging: settings.waterlogging,
        };
        // Reborrow the same seeded stream the callback uses for its own draws.
        let random = self
            .random
            .0
            .as_any()
            .downcast_mut::<WorldgenRandom<LegacyRandom>>()?;
        self.generation
            .assemble(&config, self.inner, random, settings.position)
    }
    fn template_pool(&self, name: &str) -> Option<mod_api::TemplatePool> {
        let pool = self.generation.pool(name)?;
        let elements = pool
            .weighted_elements()
            .map(|(element, weight)| {
                let Tag::Compound(data) = element.save() else {
                    unreachable!("pool element is encoded as a compound")
                };
                (mod_api::PoolElement::wrap(data), weight)
            })
            .collect();
        Some(mod_api::TemplatePool::new(pool.fallback().into(), elements))
    }
    fn add_pool_piece(
        &mut self,
        element: mod_api::PoolElement,
        position: [i32; 3],
        rotation: mod_api::StructureRotation,
        waterlogging: bool,
    ) -> Option<BoundingBox> {
        self.generation.add_element(
            element.data,
            position,
            super::native_structures::engine_rotation(rotation)?,
            waterlogging,
        )
    }
}

/// The engine's piece context, as a [`PieceContext`].
struct Placing<'a> {
    world: &'a mut dyn horizon_world::worldgen::structure::legacy::PieceWorld,
    worker: &'a WorkerResources,
    resources: &'a horizon_world::worldgen::structure::StructureResources,
    blocks: &'a dyn horizon_world::worldgen::structure::legacy::SolidRender,
    random: Draws<'a>,
    chunk_box: BoundingBox,
    chunk: ChunkPos,
}

impl<'a> Placing<'a> {
    fn new<'b>(
        inner: &'a mut horizon_world::worldgen::structure::legacy::PieceContext<'b>,
    ) -> Result<Self, PlacementQueryError> {
        let worker = WorkerResources::get(&inner.resources.registry)?;
        Ok(Self {
            world: inner.world,
            worker,
            resources: inner.resources,
            blocks: inner.blocks,
            random: Draws(inner.random),
            chunk_box: inner.chunk_box,
            chunk: inner.chunk,
        })
    }
}

impl PieceContext for Placing<'_> {
    fn metadata(&self) -> &dyn BlockMetadata {
        self.worker.metadata.as_ref()
    }
    fn chunk(&self) -> ChunkPos {
        self.chunk
    }
    fn chunk_box(&self) -> BoundingBox {
        self.chunk_box
    }
    fn random(&mut self) -> &mut dyn StructureRandom {
        &mut self.random
    }
    fn state(&self, block: BlockKey) -> BlockState {
        self.worker.state(block)
    }
    fn state_with(&self, block: BlockKey, properties: &[(&str, &str)]) -> BlockState {
        self.worker
            .state_with(&self.resources.registry, block, properties)
    }
    fn is_air(&self, state: BlockState) -> bool {
        self.worker.is_air(state)
    }
    fn block(&mut self, pos: [i32; 3]) -> Option<BlockState> {
        self.world
            .block(pos)
            .ok()
            .and_then(|state| self.worker.index.to_api(state).ok())
    }
    #[cfg_attr(not(debug_assertions), allow(unused_variables))]
    fn set_block(&mut self, pos: [i32; 3], state: BlockState) -> bool {
        if !self.chunk_box.is_inside(pos) {
            #[cfg(debug_assertions)]
            log::debug!(
                "mod structure piece write at {:?} outside the chunk box",
                pos
            );
            return false;
        }
        let Ok(state) = self.worker.index.to_engine(state) else {
            return false;
        };
        horizon_world::worldgen::structure::legacy::write_block(
            self.world,
            self.resources,
            pos,
            state,
        )
        .unwrap_or(false)
    }
    fn height(&mut self, kind: HeightmapType, x: i32, z: i32) -> Option<i32> {
        self.world.height(engine_heightmap(kind), x, z).ok()
    }
    fn solid_render(&self, state: BlockState) -> bool {
        self.worker
            .index
            .to_engine(state)
            .is_ok_and(|state| self.blocks.solid_render(state))
    }
    fn entity(&mut self, nbt: Compound) {
        if self.world.entity(nbt).is_err() {
            log::error!("Horizon: a mod structure piece's entity was refused");
        }
    }
    fn block_entity(&mut self, pos: [i32; 3], nbt: Compound) {
        if self.world.block_entity(pos, nbt).is_err() {
            log::error!("Horizon: a mod structure piece's block entity was refused");
        }
    }
    fn place_feature(
        &mut self,
        name: &str,
        position: [i32; 3],
    ) -> Result<bool, mod_api::StructureError> {
        if !self.chunk_box.is_inside(position) {
            return Ok(false);
        }
        self.world
            .place_feature(self.random.0, name, position)
            .map_err(|e| mod_api::StructureError(e.to_string()))
    }
}

/// The adapter: the game's `ModStructureType` around a mod's `StructureType`,
/// and its `LegacyPiece` around the mod's `StructurePiece`s. One adapter, no
/// second mechanism: the pieces a type returns become the engine's legacy
/// pieces, so the start cache, the saving, the cross-chunk placement and the
/// beardifier treat them like a fortress piece's.
pub(crate) struct Adapter {
    inner: Arc<dyn StructureType>,
    /// The type's namespaced id (`modid:tower`), leaked once at registration
    /// for the piece tags' `"id"`.
    id: &'static str,
}

impl ModStructureType for Adapter {
    fn prepare_config(&self, config: &serde_json::Value) -> Result<Arc<Tag>, String> {
        crate::json_nbt::json_to_tag(config)
            .map(Arc::new)
            .map_err(|error| format!("{}: {error}", self.id))
    }
    fn find_generation_point(
        &self,
        context: &mut dyn horizon_world::worldgen::structure::start::StartContext,
        generation: JigsawGeneration<'_>,
        chunk: ChunkPos,
        config: &Arc<Tag>,
        random: &mut WorldgenRandom<LegacyRandom>,
    ) -> Option<(
        [i32; 3],
        Vec<Box<dyn horizon_world::worldgen::structure::legacy::LegacyPiece>>,
    )> {
        let worker = WorkerResources::get(&generation.resources.registry).ok()?;
        let mut context = Start {
            worker,
            generation,
            inner: context,
            random: Draws(random),
            chunk,
            config,
        };
        let found = self.inner.find_generation_point(&mut context)?;
        let id = self.id;
        let pieces = found
            .pieces
            .into_iter()
            .map(|piece| {
                Box::new(ModPiece {
                    beardifier: piece.beardifier().and_then(engine_beardifier),
                    piece,
                    ty: self.inner.clone(),
                    id,
                })
                    as Box<dyn horizon_world::worldgen::structure::legacy::LegacyPiece>
            })
            .collect();
        Some((found.position, pieces))
    }
    fn after_place(
        &self,
        context: &mut horizon_world::worldgen::structure::legacy::PieceContext<'_>,
        pieces: &[BoundingBox],
    ) -> std::result::Result<(), PlacementQueryError> {
        after_place(self.inner.as_ref(), context, pieces)
    }
    fn load_piece(
        &self,
        registry: &horizon_world::registry::BlockRegistry,
        tag: &Compound,
    ) -> Option<Box<dyn horizon_world::worldgen::structure::legacy::LegacyPiece>> {
        let metadata = WorkerResources::definitions(registry).ok()?;
        // Preserve the engine's existing bad-piece refusal. The API loader's diagnostic is typed.
        let piece = self.inner.load_piece(metadata, tag).ok()?;
        Some(Box::new(ModPiece {
            beardifier: piece.beardifier().and_then(engine_beardifier),
            piece,
            ty: self.inner.clone(),
            id: self.id,
        }))
    }
}

fn after_place(
    ty: &dyn StructureType,
    context: &mut horizon_world::worldgen::structure::legacy::PieceContext<'_>,
    pieces: &[BoundingBox],
) -> std::result::Result<(), PlacementQueryError> {
    let mut context = Placing::new(context)?;
    ty.after_place(&mut context, pieces)
        .map_err(|e| PlacementQueryError::Failed(e.0))
}

/// The engine's rigid piece for a mod piece's answer; bounds whose minimum is above their
/// maximum are mod-controlled input, refused with a warning (the piece adds no terrain
/// adjustment) instead of trusting the decoder to have ordered them.
fn engine_beardifier(piece: mod_api::PieceBeardifier) -> Option<horizon_core::density::RigidPiece> {
    use horizon_core::density::{StructureBounds, TerrainAdjustment as Engine};
    use mod_api::TerrainAdjustment as Api;
    let adjustment = match piece.adjustment {
        Api::None => Engine::None,
        Api::Bury => Engine::Bury,
        Api::BeardThin => Engine::BeardThin,
        Api::BeardBox => Engine::BeardBox,
        Api::Encapsulate => Engine::Encapsulate,
    };
    let Some(bounds) = StructureBounds::new(piece.bounds.min, piece.bounds.max) else {
        log::warn!(
            "a mod structure piece's beardifier bounds {:?}..{:?} are not ordered: it adds no terrain adjustment",
            piece.bounds.min,
            piece.bounds.max
        );
        return None;
    };
    Some(horizon_core::density::RigidPiece {
        bounds,
        adjustment,
        ground_level_delta: piece.ground_level_delta,
    })
}

/// The engine's legacy piece around a mod's piece: `createTag` of the type id
/// and the piece's box around the piece's own save data.
struct ModPiece {
    piece: Arc<dyn StructurePiece>,
    beardifier: Option<horizon_core::density::RigidPiece>,
    /// The type the piece belongs to, whose `after_place` runs for the start.
    ty: Arc<dyn StructureType>,
    id: &'static str,
}
impl horizon_world::worldgen::structure::legacy::LegacyPiece for ModPiece {
    fn beardifier(&self) -> Option<horizon_core::density::RigidPiece> {
        self.beardifier
    }
    fn bounding_box(&self) -> BoundingBox {
        self.piece.bounding_box()
    }
    fn type_name(&self) -> &'static str {
        self.id
    }
    fn save(&self) -> Option<Compound> {
        let mut tag = horizon_world::worldgen::structure::legacy::piece_tag(
            self.id,
            self.bounding_box(),
            None,
            0,
        );
        self.piece.add_additional_save_data(&mut tag);
        Some(tag)
    }
    fn post_process(
        &self,
        context: &mut horizon_world::worldgen::structure::legacy::PieceContext<'_>,
    ) -> std::result::Result<(), PlacementQueryError> {
        let mut context = Placing::new(context)?;
        self.piece
            .post_process(&mut context)
            .map_err(|e| PlacementQueryError::Failed(e.0))
    }
    fn after_place(
        &self,
        context: &mut horizon_world::worldgen::structure::legacy::PieceContext<'_>,
        pieces: &[BoundingBox],
    ) -> std::result::Result<(), PlacementQueryError> {
        after_place(self.ty.as_ref(), context, pieces)
    }
}
impl std::fmt::Debug for ModPiece {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ModPiece")
            .field("id", &self.id)
            .field("piece", &self.piece)
            .finish()
    }
}

impl Adapter {
    /// Wrap `ty` as the engine's type, under the namespaced `id`.
    pub(crate) fn new(id: &str, ty: Arc<dyn StructureType>) -> Self {
        Self {
            inner: ty,
            id: Box::leak(id.to_owned().into_boxed_str()),
        }
    }
    /// The engine's type behind an `Arc`, for the registration table.
    pub(crate) fn into_engine_type(self) -> Arc<dyn ModStructureType> {
        Arc::new(self)
    }
}

#[cfg(test)]
#[path = "../../../../../docs/modding/examples/src/worldgen.rs"]
#[allow(dead_code)]
// The book example is compiled for its signatures only; TODO(arismoko/horizon#2273)
mod book_example;
#[cfg(test)]
#[path = "native_structure_types/tests.rs"]
mod tests;

/// Registered API declarations become engine adapters once, not once per chunk.
pub(in crate::game) fn installed_structure_types()
-> horizon_world::worldgen::structure::mod_types::ModStructureTypes {
    mod_api::__private::structure_type_declarations()
        .into_iter()
        .map(|(id, ty)| {
            let adapter = Adapter::new(&id, ty).into_engine_type();
            (id, adapter)
        })
        .collect()
}

pub(in crate::game) fn installed_pool_element_types() -> PoolElementTypes {
    mod_api::__private::pool_element_type_declarations()
        .into_iter()
        .map(|(id, ty)| {
            let decode = move |data: &Compound| ty.decode(data).map(|e| e.data).map_err(|e| e.0);
            (id, Arc::new(decode) as Arc<PoolElementCodec>)
        })
        .collect()
}

/// Publish native selectors once. Only a level stem naming one binds it to a set.
pub(in crate::game) fn install_candidate_selectors() {
    use horizon_world::worldgen::structure::mod_candidates::{self, Candidate, StructureCell};
    use mod_api::{StructureCandidate, StructureSpreadType};

    let selectors = mod_api::__private::structure_candidate_declarations()
        .into_iter()
        .map(|(id, selector)| {
            let callback = move |cell: &StructureCell<'_>| {
                let request = mod_api::StructureCell::new(mod_api::StructureCellParts {
                    level: cell.level,
                    generator: cell.generator,
                    structure_set: cell.structure_set,
                    seed: cell.seed,
                    cell: cell.cell,
                    spacing: cell.spacing,
                    separation: cell.separation,
                    spread: if cell.triangular {
                        StructureSpreadType::Triangular
                    } else {
                        StructureSpreadType::Linear
                    },
                    salt: cell.salt,
                });
                match selector.candidate(&request) {
                    StructureCandidate::Chunk(chunk) => Candidate::Chunk(chunk),
                    StructureCandidate::Skip => Candidate::Skip,
                    _ => Candidate::Vanilla,
                }
            };
            (id, Arc::new(callback) as _)
        })
        .collect();
    if mod_candidates::install(selectors).is_err() {
        log::warn!("Mod structure candidate selectors already installed; keeping the first table");
    }
}
