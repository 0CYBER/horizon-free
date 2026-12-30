//! Structure placement types a native mod registers: which chunks a structure set starts in
//! (`StructurePlacement`), named by the set's JSON (`data/<ns>/worldgen/structure_set/`) as
//! `"type": "modid:once"`. The mod hands the game a config schema and the rule once at startup
//! ([`register_structure_placement_type`](crate::Registrar::register_structure_placement_type)).
//!
//! The type only names chunks. The set's `salt`, `frequency`, `frequency_reduction_method`,
//! `exclusion_zone` and `locate_offset` are read and applied by the game for every type, and the
//! structure's own biome and height checks run after them. The mod's code runs on the worldgen
//! worker threads, so a type keeps no mutable state and has no `Host`.
use crate::{ChunkPos, DatapackEntry, DatapackField};
use std::sync::Arc;

/// The structure set a [`StructurePlacementType`] answers for.
// no wire: borrows the active generation state in a native-only callback.
#[derive(Clone, Copy, Debug)]
#[non_exhaustive]
pub struct StructurePlacementSet<'a> {
    /// The id of the structure set, not a structure's.
    pub structure_set: &'a str,
    /// The world's seed.
    pub seed: i64,
    /// The placement's `salt`, 0 when it has none.
    pub salt: i32,
    /// The placement's own fields, decoded by the game against the schema the type registered
    /// with: one value per schema field, defaults filled in.
    pub config: &'a DatapackEntry,
}
impl<'a> StructurePlacementSet<'a> {
    // hidden: the game builds one for each question it asks; mods only read it.
    #[doc(hidden)]
    pub fn new(structure_set: &'a str, seed: i64, salt: i32, config: &'a DatapackEntry) -> Self {
        Self {
            structure_set,
            seed,
            salt,
            config,
        }
    }
}

/// The dimension's biomes while a [`StructurePlacementType`] lists its chunks.
pub trait StructurePlacementBiomes {
    /// The biome id (`minecraft:plains`) the biome source gives at the quart position `quart`
    /// (a block position shifted right by two), before biome zoom, as
    /// `BiomeSource.getNoiseBiome`.
    fn noise_biome(&mut self, quart: [i32; 3]) -> Option<Arc<str>>;
}

/// A mod's structure placement type (`StructurePlacement`). Implemented once, kept by the game,
/// and called from several worker threads at once: the same inputs must give the same answer on
/// every thread and every run. A panic is not caught and takes the game's crash path.
pub trait StructurePlacementType: Send + Sync + 'static {
    /// Every chunk the set may start in, when they are few enough to list. The game asks once
    /// per dimension, before the first chunk's structures are decided, and keeps the answer, so
    /// this is the place to search the biomes. `/locate` and maps find a listed set's
    /// structures. `None` (the default) for a set decided chunk by chunk.
    ///
    /// At most 4095 chunks, vanilla's own limit for concentric rings; a longer list ends the
    /// game with a crash that names the type. A set with no biome in the dimension is not asked,
    /// so another set's exclusion zone does not see its list there, as with rings.
    fn chunks(
        &self,
        _set: &StructurePlacementSet<'_>,
        _biomes: &mut dyn StructurePlacementBiomes,
    ) -> Option<Vec<ChunkPos>> {
        None
    }
    /// `StructurePlacement.isPlacementChunk`: whether the set may start in `chunk`. Asked for
    /// each generated chunk, and for each chunk of an exclusion zone around one, only when
    /// [`chunks`](Self::chunks) answered `None`, or was not asked: the dimension has no biome for
    /// the set, and only another set's exclusion zone looks at it. `/locate` does not find these
    /// sets, as vanilla's search knows only its own placement types.
    fn is_placement_chunk(&self, _set: &StructurePlacementSet<'_>, _chunk: ChunkPos) -> bool {
        false
    }
}

/// One registered structure placement type, as the game's startup adapter reads it.
// hidden: the game's startup adapter reads the registered types; mods declare them through the registrar.
// no wire: native-only, read by the game's startup adapter in-process
#[doc(hidden)]
#[derive(Clone)]
#[non_exhaustive]
pub struct StructurePlacementTypeDeclaration {
    /// The namespaced id (`mymod:once`).
    pub id: Arc<str>,
    /// The `[mod] id` of the mod that registered it, for a crash report to name.
    pub mod_id: &'static str,
    /// The schema the placement's own fields are decoded against.
    pub config: Arc<[DatapackField]>,
    /// The mod's rule.
    pub placement_type: Arc<dyn StructurePlacementType>,
}

impl StructurePlacementTypeDeclaration {
    /// One registration, as the registrar accepted it.
    // hidden: only the registrar in horizon-mod-api builds one; mods register the type instead.
    #[doc(hidden)]
    pub fn new(
        id: Arc<str>,
        mod_id: &'static str,
        config: Arc<[DatapackField]>,
        placement_type: Arc<dyn StructurePlacementType>,
    ) -> Self {
        Self {
            id,
            mod_id,
            config,
            placement_type,
        }
    }
}

/// Registered structure placement types for the hidden game integration boundary.
// hidden: the game's startup adapter reads the registered types; mods declare them through the registrar.
#[doc(hidden)]
pub fn structure_placement_type_declarations()
-> impl Iterator<Item = (&'static str, StructurePlacementTypeDeclaration)> {
    let declarations = crate::parts::installed_structure_placement_type_list();
    (0..declarations.len()).map(move |index| {
        let declaration = &declarations[index];
        (
            crate::parts::static_name(&declaration.id),
            declaration.clone(),
        )
    })
}
