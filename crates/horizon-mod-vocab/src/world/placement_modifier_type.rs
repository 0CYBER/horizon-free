//! Placement modifier types a native mod registers: a rule of its own in a placed feature's
//! `placement` list (`data/<ns>/worldgen/placed_feature/`), named as `"type": "modid:height_band"`
//! and mixed freely with vanilla's modifiers. The mod hands the game a config schema and the rule
//! once at startup
//! ([`register_placement_modifier_type`](crate::Registrar::register_placement_modifier_type)).
//!
//! As for a [`FeatureType`](crate::FeatureType), the game reads the config itself against the
//! schema, and the mod's code runs only on the worldgen worker threads, many placements at once:
//! a type keeps no mutable state and sees only the [`PlacementModifierContext`] it is lent.
use crate::{
    BiomeKey, BlockMetadata, BlockState, DatapackEntry, DatapackField, HeightmapType, TagKey,
    world::feature_type::FeatureError, world::random::RandomSource,
};
use std::sync::Arc;

/// A mod's placement modifier type (`PlacementModifier`): turns one position into the positions
/// the next modifier, or the feature, takes. Implemented once, kept by the game, and called from
/// many worker threads at once.
///
/// It must be deterministic (the same world seed, origin, config and draws give the same
/// positions on every thread and every run) and must not panic: a panic is not caught and takes
/// the game's crash path, naming the mod and the type.
pub trait PlacementModifierType: Send + Sync + 'static {
    /// `PlacementModifier.getPositions(context, random, origin)`: the positions, in order. An
    /// empty list drops `origin`; one holding only `origin` keeps it, as a vanilla filter does.
    /// An `Err` fails this placed feature, which the game reports as it does a vanilla one that
    /// fails.
    fn positions(
        &self,
        context: &mut dyn PlacementModifierContext,
        origin: [i32; 3],
    ) -> Result<Vec<[i32; 3]>, FeatureError>;
}

/// What a [`PlacementModifierType`] sees while it runs (`PlacementContext`): its decoded config,
/// the placed feature's random and reads of the world the feature is about to place in.
///
/// A read the world refuses (outside what it may touch) ends the placement: the remaining reads
/// answer `None` and the game reports the failure as it does a vanilla feature's. A query this
/// world can't answer at all answers `None` without ending it.
pub trait PlacementModifierContext {
    /// Immutable block metadata, safe to borrow on this worker; read a state's properties with
    /// [`BlockState::property`].
    fn metadata(&self) -> &dyn BlockMetadata;
    /// The modifier's config, decoded by the game against the schema the type registered with:
    /// one value per schema field, defaults filled in.
    fn config(&self) -> &DatapackEntry;
    /// The placed feature's random, the stream the modifiers around this one draw from.
    fn random(&mut self) -> &mut dyn RandomSource;
    /// The level's lowest block Y, or `None` when this world can't say.
    fn min_y(&mut self) -> Option<i32>;
    /// The level's highest block Y, or `None` when this world can't say.
    fn max_y(&mut self) -> Option<i32>;
    /// The world seed, or `None` when this world can't say.
    fn seed(&mut self) -> Option<i64>;
    /// The id of the dimension being decorated (`minecraft:overworld`), or `None` when this
    /// world can't say.
    fn dimension(&mut self) -> Option<&str>;
    /// Whether `state` is one of the air blocks.
    fn is_air(&self, state: BlockState) -> bool;
    /// The state at `pos` (`PlacementContext.getBlockState`).
    fn block(&mut self, pos: [i32; 3]) -> Option<BlockState>;
    /// Whether the block at `pos` is in the block tag `tag`.
    fn block_in_tag(&mut self, pos: [i32; 3], tag: TagKey) -> Option<bool>;
    /// The resolved biome at `pos`, or `None` when it is unavailable or has no [`BiomeKey`] in
    /// the active world-data snapshot.
    fn biome(&mut self, pos: [i32; 3]) -> Option<BiomeKey>;
    /// The height of the heightmap kind at (x, z) (`PlacementContext.getHeight`).
    fn height(&mut self, kind: HeightmapType, x: i32, z: i32) -> Option<i32>;
}

/// One registered placement modifier type, as the game's startup adapter reads it.
// hidden: the game's startup adapter reads the registered types; mods declare them through the registrar.
// no wire: native-only, read by the game's startup adapter in-process; a wasm mod can't register a
// placement modifier type
#[doc(hidden)]
#[derive(Clone)]
#[non_exhaustive]
pub struct PlacementModifierTypeDeclaration {
    /// The namespaced id (`mymod:height_band`).
    pub id: Arc<str>,
    /// The `[mod] id` of the mod that registered it, for a crash report to name.
    pub mod_id: &'static str,
    /// The schema every modifier of this type's config is decoded against.
    pub config: Arc<[DatapackField]>,
    /// The mod's rule.
    pub modifier_type: Arc<dyn PlacementModifierType>,
}

impl PlacementModifierTypeDeclaration {
    /// One registration, as the registrar accepted it.
    // hidden: only the registrar in horizon-mod-api builds one; mods register the type instead.
    #[doc(hidden)]
    pub fn new(
        id: Arc<str>,
        mod_id: &'static str,
        config: Arc<[DatapackField]>,
        modifier_type: Arc<dyn PlacementModifierType>,
    ) -> Self {
        Self {
            id,
            mod_id,
            config,
            modifier_type,
        }
    }
}

/// Registered placement modifier types for the hidden game integration boundary.
// hidden: the game's startup adapter reads the registered types; mods declare them through the registrar.
#[doc(hidden)]
pub fn placement_modifier_type_declarations()
-> impl Iterator<Item = (&'static str, PlacementModifierTypeDeclaration)> {
    let declarations = crate::parts::installed_placement_modifier_type_list();
    (0..declarations.len()).map(move |index| {
        let declaration = &declarations[index];
        (
            crate::parts::static_name(&declaration.id),
            declaration.clone(),
        )
    })
}
