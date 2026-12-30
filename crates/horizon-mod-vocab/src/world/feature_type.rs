//! Feature types a native mod registers: a worldgen feature kind of its own, named by data pack
//! feature JSON (`data/<ns>/worldgen/feature/`) as `"type": "modid:boulder"`. The mod hands the
//! game a config schema and a placer once at startup
//! ([`register_feature_type`](crate::Registrar::register_feature_type)); every placed feature,
//! biome step, selector and `/place feature` naming the type then places by the mod's code.
//!
//! The game reads each feature's config itself, against the schema, while worldgen data loads:
//! no mod code runs to decode, so a config is accepted or refused the same way whenever it
//! loads. The mod's code runs only to place, on the worldgen worker threads, many features at
//! once, so a type keeps no mutable state and sees only the [`FeatureContext`] it is lent.
//! Everything around the feature stays the game's own: the placed feature's modifiers, the
//! biome's decoration steps and the feature seed.
use crate::{
    BiomeKey, BlockKey, BlockMetadata, BlockState, BlockUpdateFlags, Compound, DatapackEntry,
    DatapackField, HeightmapType, TagKey, world::random::RandomSource,
};
use std::sync::Arc;

/// A mod's feature type: places one configured feature at a position. Implemented once, kept by
/// the game, and called from many worker threads at once.
///
/// It must place deterministically (the same world seed, origin, config and draws give the same
/// blocks on every thread and every run). A callback error or panic discards the
/// placement, reports the mod and type, and disables that registration for this session.
pub trait FeatureType: Send + Sync + 'static {
    /// Place at `origin`, reading the feature's config with [`FeatureContext::config`].
    /// `Ok(true)` when it placed, `Ok(false)` when it chose not to (as vanilla's `place`
    /// answering `false`). Only `Ok(true)` commits staged blocks, entities and their updates.
    /// A world read failure aborts placement without disabling the type. Reserve `Err` for
    /// faults in the callback itself.
    fn place(
        &self,
        context: &mut dyn FeatureContext,
        origin: [i32; 3],
    ) -> Result<bool, FeatureError>;
}

/// Why a mod feature's placement failed: wraps whatever error the mod's own code produced.
// no wire: feature types are native-only (a wasm mod's registration is refused), so the error never
// crosses the wasm boundary
// exhaustive: its one field is private, so it is only ever built through [`FeatureError::new`]
pub struct FeatureError(Box<dyn std::error::Error + Send + Sync + 'static>);

impl FeatureError {
    /// A failure caused by `cause`.
    pub fn new(cause: impl std::error::Error + Send + Sync + 'static) -> Self {
        Self(Box::new(cause))
    }
}
impl std::fmt::Debug for FeatureError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        std::fmt::Debug::fmt(&self.0, f)
    }
}
impl std::fmt::Display for FeatureError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        std::fmt::Display::fmt(&self.0, f)
    }
}
impl std::error::Error for FeatureError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&*self.0)
    }
}

/// What a [`FeatureType`] sees while it places: the world around the origin (the chunk being
/// decorated and the ring of chunks around it, or the live level for `/place feature`), the
/// feature's decoded config, the placed feature's random and the block metadata to build states
/// from.
///
/// A write outside the writable area answers `false` and the feature can continue. A query
/// this world can't answer at all likewise answers `None`. A world error, such as a read
/// beyond the generation region, discards the placement. All subsequent reads answer
/// `None` and writes answer `false` for the rest of the call.
pub trait FeatureContext {
    /// Immutable block metadata, safe to borrow on this worker; build states with
    /// [`BlockState::with`] and read their properties with [`BlockState::property`].
    fn metadata(&self) -> &dyn BlockMetadata;
    /// The feature's config, decoded by the game against the schema the type registered with:
    /// one value per schema field, defaults filled in.
    fn config(&self) -> &DatapackEntry;
    /// The placed feature's random, seeded by the game as it seeds its own features' draws for
    /// this feature in this chunk.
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
    /// The block's default state. Resolve it once per placement rather than per block.
    fn state(&self, block: BlockKey) -> BlockState;
    /// The block's default state with each named property set to the given value; a property the
    /// block lacks, or a value it can't take, is left at its default.
    fn state_with(&self, block: BlockKey, properties: &[(&str, &str)]) -> BlockState;
    /// Whether `state` is one of the air blocks.
    fn is_air(&self, state: BlockState) -> bool;
    /// The state at `pos`, or `None` once a read or write failed.
    fn block(&mut self, pos: [i32; 3]) -> Option<BlockState>;
    /// Whether the block at `pos` is in the block tag `tag`, or `None` once a read or write
    /// failed or when this world has no tags to ask.
    fn block_in_tag(&mut self, pos: [i32; 3], tag: TagKey) -> Option<bool>;
    /// The resolved biome at `pos`, or `None` when the biome is unavailable at `pos`, has no
    /// [`BiomeKey`] in the active world-data snapshot, or once a read or write has failed.
    fn biome(&mut self, pos: [i32; 3]) -> Option<BiomeKey>;
    /// Does the stored noise biome at the absolute quart coordinates match this namespaced
    /// biome id? Shift each block coordinate right by two to get its quart. This reads the
    /// generation palette directly, before biome zoom. A live world without that palette
    /// returns `None`. Reading outside the generation region ends this placement.
    fn noise_biome_is(&mut self, _quart: [i32; 3], _id: &str) -> Option<bool> {
        None
    }
    /// The placing world's sea level in blocks, if available.
    fn sea_level(&mut self) -> Option<i32> {
        None
    }
    /// Whether this world lets the feature write at `pos`. A [`set_block`](Self::set_block)
    /// outside it is skipped anyway; asking first saves building a state for nothing.
    fn ensure_can_write(&mut self, pos: [i32; 3]) -> bool;
    /// Write `state` at `pos` with `flags`, answering as vanilla's `setBlock` does in the world
    /// the feature places in. During worldgen (`WorldGenRegion`) `true` means the write was
    /// accepted, not that the block changed: a write of the block already there, or into a chunk
    /// that is already complete, still answers `true`, and `false` means `pos` is outside what
    /// this world lets the feature write (see [`ensure_can_write`](Self::ensure_can_write)). In
    /// the live world (a feature placed by a command or a mod at runtime, as `Level.setBlock`)
    /// `true` means the block changed: a write of the block already there, or at an unloaded or
    /// out-of-bounds position, answers `false`. Either way `false` once the feature has failed.
    /// The flags reach
    /// the world as given, as vanilla's `setBlock` takes them: most features write with
    /// `NEIGHBORS | CLIENTS`, some with `CLIENTS` alone or
    /// `INVISIBLE | SKIP_BLOCK_ENTITY_SIDE_EFFECTS`.
    fn set_block(&mut self, pos: [i32; 3], state: BlockState, flags: BlockUpdateFlags) -> bool;
    /// The height of the heightmap kind at (x, z), or `None` once a read or write failed.
    fn height(&mut self, kind: HeightmapType, x: i32, z: i32) -> Option<i32>;
    /// Stage `nbt` for the block at `pos`, including a block written earlier in this call.
    /// The block determines the entity type. A supplied `id` must match. Coordinates come
    /// from `pos`. Returns `false` for invalid data, an unsupported block or a non-writable
    /// position. On success a live level saves the entity and notifies tracking clients.
    fn block_entity(&mut self, pos: [i32; 3], nbt: Compound) -> bool;
    /// `BlockState.isFaceSturdy(level, pos, face, support)` of the block at `pos`: whether its
    /// `face` gives `support` (a full face, or the centre post a lantern or torch needs), from
    /// its shape in this world, as a block's `canSurvive` asks about the neighbour it hangs on.
    /// `None` where this world cannot answer: `SupportType::Rigid` (not backed during
    /// worldgen) or a world with no shape data. Decide as if unsupported in that case. A
    /// position outside the region the feature may read ends the feature, as a read of
    /// `block` does: later writes return `false`.
    fn is_face_sturdy(
        &mut self,
        _pos: [i32; 3],
        _face: crate::BlockFace,
        _support: crate::SupportType,
    ) -> Option<bool> {
        None
    }
    /// `MultifaceBlock.canAttachTo` for a vine, glow lichen or sculk vein block standing at
    /// `pos` that wants to grow a side on `face`: whether the neighbour `pos + face` has a
    /// supporting face towards it (a sturdy support face or a full collision face, so leaves
    /// count where `is_face_sturdy` says no). It reads the neighbour only; `pos` itself may be
    /// air. `None` where this world cannot answer (no attachment data). A neighbour outside
    /// the region the feature may read ends the feature, as a read of `block` does.
    fn can_attach_to(&mut self, _pos: [i32; 3], _face: crate::BlockFace) -> Option<bool> {
        None
    }
    /// `BlockState.canOcclude()` of the block at `pos` (the block property `noOcclusion` turns
    /// off: stone, slabs and stairs occlude, glass, leaves, doors and plants do not; it is not
    /// `isSolidRender`, which also needs a full cube). `None` where this world cannot answer (no
    /// occlusion data); a `pos` outside the region the feature may read ends the feature, as a
    /// read of `block` does.
    fn can_occlude(&mut self, _pos: [i32; 3]) -> Option<bool> {
        None
    }
}

/// A registered feature type.
pub(crate) struct FeatureTypeInfo {
    pub(crate) id: Box<str>,
    /// The `[mod] id` of the mod that registered it, for a crash report to name.
    pub(crate) mod_id: &'static str,
    /// The schema every feature of this type's config is decoded against.
    pub(crate) config: Arc<[DatapackField]>,
    pub(crate) feature_type: Arc<dyn FeatureType>,
}

/// One registered feature type, as the game's startup adapter reads it.
// hidden: the game's startup adapter reads the registered types; mods declare them through the registrar.
// no wire: native-only, read by the game's startup adapter in-process; a wasm mod can't register a
// feature type
// exhaustive: built only here, by [`feature_type_declarations`]
#[doc(hidden)]
pub struct FeatureTypeDeclaration {
    /// The namespaced id (`mymod:boulder`).
    pub id: &'static str,
    /// The `[mod] id` of the mod that registered it.
    pub mod_id: &'static str,
    /// The config schema.
    pub config: Arc<[DatapackField]>,
    /// The mod's placer.
    pub feature_type: Arc<dyn FeatureType>,
}

/// Registered feature types for the hidden game integration boundary.
// hidden: the game's startup adapter reads the registered types; mods declare them through the registrar.
#[doc(hidden)]
pub fn feature_type_declarations() -> Vec<FeatureTypeDeclaration> {
    crate::parts::installed_feature_type_list()
        .iter()
        .map(|info| FeatureTypeDeclaration {
            id: crate::parts::static_name(&info.id),
            mod_id: info.mod_id,
            config: info.config.clone(),
            feature_type: info.feature_type.clone(),
        })
        .collect()
}

/// Decodes one feature JSON object (`{"type": "mymod:boulder", ...}`) against its type's config
/// schema: every key but `type` must be a schema field. Runs no mod code.
// hidden: the game decodes features while worldgen data loads; mods read the decoded config.
#[doc(hidden)]
pub fn decode_feature_config(
    config: &[DatapackField],
    json: &str,
) -> Result<DatapackEntry, crate::DatapackDecodeError> {
    let value: serde_json::Value = serde_json::from_str(json)
        .map_err(|error| crate::DatapackDecodeError::Malformed(error.to_string()))?;
    let serde_json::Value::Object(mut object) = value else {
        return Err(crate::DatapackDecodeError::NotAnObject);
    };
    object.remove("type");
    super::datapack_registry::decode_record(config, &object)
}

#[cfg(test)]
mod tests {
    use super::FeatureError;
    use std::error::Error;

    #[derive(Debug)]
    struct Cause;
    impl std::fmt::Display for Cause {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("the cause")
        }
    }
    impl Error for Cause {}

    /// The error a mod wrapped is the feature error's source, so a report walking the chain
    /// reaches it.
    #[test]
    fn a_feature_errors_source_is_the_wrapped_cause() {
        let error = FeatureError::new(Cause);
        let source = error.source().expect("the wrapped cause");
        assert!(source.is::<Cause>(), "{source:?}");
        assert_eq!(source.to_string(), "the cause");
    }
}
