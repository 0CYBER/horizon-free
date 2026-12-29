//! Chunk generators a mod registers (vanilla's `ChunkGenerator`), handed over
//! once at startup and looked up when a level's stem names one. Runs on the
//! worldgen worker threads, so a generator keeps no mutable state and its
//! chunk carries no `Host`.
use crate::registry::BlockStateId;
use horizon_core::{
    identifier::Identifier,
    nbt::{Compound, JavaString, Tag},
    position::ChunkPos,
};
use std::{
    borrow::Cow,
    collections::BTreeMap,
    sync::{Arc, OnceLock},
};

/// The chunk a generator fills: vanilla's `ChunkAccess`, as far as terrain
/// needs it. Positions are world blocks.
pub trait ChunkAccess {
    /// The immutable registry whose numeric states this chunk stores.
    fn registry(&self) -> &'static crate::registry::BlockRegistry;
    /// `ChunkAccess.getPos`.
    fn pos(&self) -> ChunkPos;
    /// The id of the level this chunk belongs to.
    fn level(&self) -> &str;
    /// The level's seed: the world's seed.
    fn seed(&self) -> i64;
    /// The lowest block Y the terrain fills: the level's, or with
    /// [`VanillaStages`] its noise settings'.
    fn min_y(&self) -> i32;
    /// The blocks up from `min_y` the terrain fills: the level's build height,
    /// or with [`VanillaStages`] its noise settings' height.
    fn height(&self) -> i32;
    /// A block state by block name (`stone`, `minecraft:oak_log`), with its
    /// default properties; air for a block the game doesn't have.
    fn state(&self, name: &str) -> BlockStateId;
    /// A block state by block name with properties (`oak_log` with `axis=y`);
    /// missing properties keep defaults.
    fn state_with(&self, name: &str, properties: &[(&str, &str)]) -> BlockStateId;
    /// `setBlockState`: write `state` at `pos`, answering whether it was
    /// written. A position outside the chunk or that range is skipped.
    fn set_block(&mut self, pos: [i32; 3], state: BlockStateId) -> bool;
    /// `ChunkAccess.setBlockEntityNbt`: attach pending block-entity NBT to this chunk, replacing
    /// any pending data at the same block position.
    fn set_block_entity_nbt(&mut self, nbt: Compound);
    /// The name of the biome stored at block `pos` of this chunk (`minecraft:plains`), read from
    /// the chunk's biome cells, which are filled before the terrain. None for a position outside
    /// the chunk or its range, and for a chunk whose level has no named biome table.
    fn biome_at(&self, pos: [i32; 3]) -> Option<String> {
        let _ = pos;
        None
    }
}

/// The chunk's biome cells at the biome step: vanilla's `ChunkAccess.fillBiomesFromNoise`.
pub trait ChunkBiomes {
    /// `ChunkAccess.getPos`.
    fn pos(&self) -> ChunkPos;
    /// The id of the level this chunk belongs to.
    fn level(&self) -> &str;
    /// The level's seed: the world's seed.
    fn seed(&self) -> i64;
    /// The lowest block Y the chunk stores.
    fn min_y(&self) -> i32;
    /// The vertical block span the chunk stores.
    fn height(&self) -> i32;
    /// `ChunkAccess.fillBiomesFromNoise`: fill every 4×4×4 biome cell of the chunk in
    /// vanilla's `LevelChunkSection.fillBiomesFromNoise` order (sections bottom to top,
    /// within each section x, then y, then z).
    fn fill_biomes_from_noise(&mut self, resolver: &mut dyn FnMut([i32; 3]) -> Cow<'static, str>);
}

/// `BlockEntity.getPosFromTag`: read `x`, `y` and `z` via `getIntOr(..., 0)`. If the position
/// lies in another chunk, move it into `chunk` at the same local section offset with vanilla's
/// warning.
pub fn block_entity_pos(chunk: ChunkPos, nbt: &Compound) -> [i32; 3] {
    use super::structure::saved_legacy::int_value;
    let x = int_value(nbt.get(&JavaString::from("x")));
    let y = int_value(nbt.get(&JavaString::from("y")));
    let z = int_value(nbt.get(&JavaString::from("z")));
    if (x >> 4) != chunk.x || (z >> 4) != chunk.z {
        let id = match nbt.get(&JavaString::from("id")) {
            Some(Tag::String(s)) => s.to_string_lossy(),
            _ => String::new(),
        };
        let moved = [(chunk.x << 4) + (x & 15), y, (chunk.z << 4) + (z & 15)];
        log::warn!(
            "Block entity {id} at [{x}, {y}, {z}] is out of bounds for chunk {:?}, moving to {:?}",
            chunk,
            moved
        );
        return moved;
    }
    [x, y, z]
}

/// Resolve and validate a pending block-entity position for `chunk` within `[min_y, min_y + height)`.
/// Drops data whose `id` is missing or not a valid identifier (`BlockEntity.loadStatic`) or whose
/// `y` is outside the chunk's vertical range.
pub fn pending_block_entity_pos(
    chunk: ChunkPos,
    min_y: i32,
    height: i32,
    nbt: &Compound,
) -> Option<[i32; 3]> {
    let Some(Tag::String(id)) = nbt.get(&JavaString::from("id")) else {
        return None;
    };
    if Identifier::parse(&id.to_string_lossy()).is_err() {
        return None;
    }
    let pos = block_entity_pos(chunk, nbt);
    (min_y..min_y + height).contains(&pos[1]).then_some(pos)
}

/// `ProtoChunk.setBlockEntityNbt`: replace a pending write only after validating it.
pub fn write_pending(
    pending: &mut Vec<([i32; 3], Compound)>,
    chunk: ChunkPos,
    min_y: i32,
    height: i32,
    nbt: Compound,
) {
    if let Some(pos) = pending_block_entity_pos(chunk, min_y, height, &nbt) {
        pending.retain(|(p, _)| *p != pos);
        pending.push((pos, nbt));
    }
}

/// The vanilla stages a level runs around a mod's terrain
/// ([`OverworldGenerator::for_mod`](super::generator::OverworldGenerator::for_mod)).
/// None of them is the generator's terrain alone.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct VanillaStages {
    /// The noise settings' material rule over the terrain.
    pub surface: bool,
    /// The biomes' carvers, with the noise settings' aquifer.
    pub carvers: bool,
    /// The structure starts and references, and the pieces in FEATURES.
    pub structures: bool,
    /// The biomes' placed features in FEATURES.
    pub features: bool,
}

impl VanillaStages {
    /// Whether the level runs any of them.
    pub fn any(self) -> bool {
        self.surface || self.carvers || self.structures || self.features
    }
}

/// A chunk generator's engine side, as the executable's adapter sees it.
/// `Send + Sync` because neighbouring chunks fill at once on worker threads;
/// the same seed gives the same terrain.
pub trait ModChunkGenerator: Send + Sync {
    /// The level's generator, decoded once from the stem's `generator` object.
    /// None keeps the registration. An error refuses the level.
    fn for_settings(&self, _settings: &str) -> Option<Result<Arc<dyn ModChunkGenerator>, String>> {
        None
    }
    /// `ChunkGenerator.buildTerrain`: the chunk's terrain.
    fn build_terrain(&self, chunk: &mut dyn ChunkAccess);
    /// `ChunkGenerator.createBiomes`: fill the chunk's biome cells at the biome step,
    /// after the level's biome source has filled them. The default keeps the source's biomes.
    fn create_biomes(&self, chunk: &mut dyn ChunkBiomes) {
        let _ = chunk;
    }
    /// The vanilla stages the registered or configured generator requested.
    fn vanilla_stages(&self) -> VanillaStages {
        VanillaStages::default()
    }
    /// Whether the generator may leave chunks to vanilla ([`owns_chunk`](Self::owns_chunk)),
    /// read once per generator. When true the level's pipeline is vanilla's whole pipeline
    /// and the mod's terrain and [`vanilla_stages`](Self::vanilla_stages) apply to the chunks it
    /// owns only.
    fn declines_chunks(&self) -> bool {
        false
    }
    /// The vanilla stages the chunk it owns at `pos` runs (per zone "keep structures, caves,
    /// decoration"); defaults to [`vanilla_stages`](Self::vanilla_stages). Only asked when
    /// [`declines_chunks`](Self::declines_chunks) is true.
    fn stages_at(&self, _level: &str, _seed: i64, _pos: ChunkPos) -> VanillaStages {
        self.vanilla_stages()
    }
    /// Whether the generator builds the terrain of the chunk at `pos`; false leaves that chunk
    /// to vanilla's noise terrain, surface, carvers, structures and features. Pure and cheap:
    /// asked more than once per chunk, on worker threads. Only asked when
    /// [`declines_chunks`](Self::declines_chunks) is true.
    fn owns_chunk(&self, _level: &str, _seed: i64, _pos: ChunkPos) -> bool {
        true
    }
    /// Whether the chunk it owns at `pos` gets the creature packs vanilla adds to a freshly
    /// generated chunk (`spawnOriginalMobs`) and the mobs of its structures. False by default.
    /// A chunk it declines always gets them (the noise settings may still turn them off).
    fn mobs_at(&self, _level: &str, _seed: i64, _pos: ChunkPos) -> bool {
        false
    }
}

/// The installed generators, `modid:void` → generator. Set once, before any
/// world opens (the executable hands the mods' registrations over).
pub type ModChunkGenerators = BTreeMap<Identifier, Arc<dyn ModChunkGenerator>>;

static MOD_GENERATORS: OnceLock<ModChunkGenerators> = OnceLock::new();
static EMPTY: ModChunkGenerators = BTreeMap::new();

/// Install the process-wide table once; a second installation keeps the first.
pub fn install_mod_chunk_generators(
    generators: ModChunkGenerators,
) -> Result<(), ModChunkGenerators> {
    MOD_GENERATORS.set(generators)
}

/// The installed generators: empty until the executable installs the mods'.
pub fn mod_chunk_generators() -> &'static ModChunkGenerators {
    MOD_GENERATORS.get().unwrap_or(&EMPTY)
}

/// The vanilla levels a mod's generator owns, `level` → generator id (`replace_level_generator`).
/// Set once, with the generators.
pub type LevelGeneratorReplacements = BTreeMap<String, Identifier>;

static LEVEL_REPLACEMENTS: OnceLock<LevelGeneratorReplacements> = OnceLock::new();
static NO_REPLACEMENTS: LevelGeneratorReplacements = BTreeMap::new();

/// Install the process-wide table once; a second installation keeps the first.
pub fn install_level_generator_replacements(
    replacements: LevelGeneratorReplacements,
) -> Result<(), LevelGeneratorReplacements> {
    LEVEL_REPLACEMENTS.set(replacements)
}

/// The installed replacements: empty until the executable installs the mods'.
pub fn level_generator_replacements() -> &'static LevelGeneratorReplacements {
    LEVEL_REPLACEMENTS.get().unwrap_or(&NO_REPLACEMENTS)
}

/// `stem` (a level stem as JSON) with its generator's type swapped for `generator`, keeping the
/// stem's own settings and biome source: the stem `{"type": generator, "settings": ...,
/// "biome_source": ...}` the level would have been given. None when the stem has no generator object.
pub fn with_generator_type(
    stem: &serde_json::Value,
    generator: &Identifier,
) -> Option<serde_json::Value> {
    let mut stem = stem.clone();
    stem.get_mut("generator")?
        .as_object_mut()?
        .insert("type".to_owned(), generator.to_string().into());
    Some(stem)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn with_generator_type_replaces_only_generator_type() {
        let stem = json!({
            "type": "minecraft:overworld",
            "generator": {
                "type": "minecraft:noise",
                "settings": "minecraft:overworld",
                "biome_source": {"type": "minecraft:fixed", "biome": "minecraft:plains"}
            }
        });
        let replacement = Identifier::parse("example:custom").unwrap();
        let replaced = with_generator_type(&stem, &replacement).unwrap();
        assert_eq!(replaced["generator"]["type"], "example:custom");
        assert_eq!(replaced["generator"]["settings"], "minecraft:overworld");
        assert_eq!(
            replaced["generator"]["biome_source"]["biome"],
            "minecraft:plains"
        );
        assert!(
            with_generator_type(&json!({"type": "minecraft:overworld"}), &replacement).is_none()
        );
    }

    #[test]
    fn pending_block_entity_pos_validates_id_height_and_moves_wrong_chunk() {
        let chunk = ChunkPos::new(2, -3);
        let mut nbt = Compound::default();
        nbt.insert("id".into(), Tag::String("minecraft:chest".into()));
        nbt.insert("x".into(), Tag::Int(35));
        nbt.insert("y".into(), Tag::Int(70));
        nbt.insert("z".into(), Tag::Int(-43));
        assert_eq!(
            pending_block_entity_pos(chunk, -64, 384, &nbt),
            Some([35, 70, -43])
        );
        // Wrong chunk: x=55 (local 7) -> chunk 2 * 16 + 7 = 39; z=-12 (local 4) -> -3 * 16 + 4 = -44.
        nbt.insert("x".into(), Tag::Int(55));
        nbt.insert("z".into(), Tag::Int(-12));
        assert_eq!(
            pending_block_entity_pos(chunk, -64, 384, &nbt),
            Some([39, 70, -44])
        );
        // Outside vertical bounds.
        nbt.insert("y".into(), Tag::Int(320));
        assert_eq!(pending_block_entity_pos(chunk, -64, 384, &nbt), None);
        // Invalid id.
        nbt.insert("y".into(), Tag::Int(70));
        nbt.insert("id".into(), Tag::String("Not Valid!".into()));
        assert_eq!(pending_block_entity_pos(chunk, -64, 384, &nbt), None);
        // Missing id.
        nbt.remove(&JavaString::from("id"));
        assert_eq!(pending_block_entity_pos(chunk, -64, 384, &nbt), None);
    }
}
