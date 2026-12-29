//! Feature types a mod registers, handed over once at startup and looked up when feature JSON
//! names one (`{"type": "modid:boulder", ...}`). A decoded one is a node of the feature graph
//! like a vanilla feature: placed features, biome steps, selectors and `/place feature` all
//! reach it, and it writes through the same world the vanilla features write through. Like a
//! mod's density function it runs on the worldgen worker threads, so it keeps no mutable state
//! and has no `Host`.
//!
//! Decoding runs no mod code: the executable's adapter reads the config against the schema the
//! type registered with. Anything the mod's code needs from the world's block registry is
//! looked up when the feature places, through the world it places in.
use super::{
    feature::{FeatureError, FeatureWorld},
    feature_graph::FeatureExecutionError,
    placement::{PlacementContext, PlacementQueryError},
};
use crate::{heightmap::HeightmapType, registry::BlockRegistry, registry::BlockStateId};
use horizon_core::random::RandomSource;
use std::collections::BTreeMap;
use std::sync::{Arc, OnceLock};

pub mod journal;

/// A feature type's engine side, as the executable's adapter sees it.
pub trait ModFeatureType: Send + Sync {
    /// One `{"type": "modid:name", ...}` object, as JSON text, into its feature; `Err` leaves
    /// the feature JSON that holds it undecoded. Must not depend on the world it will place in.
    fn decode(&self, json: &str) -> Result<Arc<dyn ModFeature>, String>;
}

/// A decoded feature. The executable contains faults at the mod call, not around the
/// engine's placement and commit. Only `Ok(true)` publishes this call's journal.
pub trait ModFeature: Send + Sync {
    /// Place at `origin`: `Ok(true)` when it placed, `Ok(false)` when it chose not to, `Err`
    /// with the reason when the placement failed.
    fn place(
        &self,
        world: &mut dyn ModFeatureWorld,
        random: &mut dyn ModFeatureRandom,
        origin: [i32; 3],
    ) -> Result<bool, String>;
}

/// The world a mod feature places in. Once a read or write fails, reads (`seed`, `min_y` and
/// `max_y` too) answer `None` and writes `false`; the failure is the feature's result. A query
/// the world can't answer at all (`block_in_tag`, `seed`, `dimension`, `min_y`, `max_y`)
/// answers `None` without failing the feature.
pub trait ModFeatureWorld {
    /// The first refused world read or write takes precedence over a mod's return value.
    fn failed(&self) -> bool {
        false
    }
    /// Stage a validated block entity at its owning block, in write order.
    fn block_entity(&mut self, _position: [i32; 3], _nbt: horizon_core::nbt::Compound) -> bool {
        false
    }
    /// The block registry the world's state ids belong to; `None` where the world has none.
    fn registry(&self) -> Option<&BlockRegistry>;
    fn block(&mut self, position: [i32; 3]) -> Option<BlockStateId>;
    /// Whether the block at `position` is in the block tag `tag` (`minecraft:logs`).
    fn block_in_tag(&mut self, position: [i32; 3], tag: &str) -> Option<bool>;
    /// Canonical biome id (`minecraft:plains`) at `position`, or `None` when unavailable.
    fn biome(&mut self, position: [i32; 3]) -> Option<&str>;
    /// Compare an absolute quart cell in the generation palette with a biome id.
    fn noise_biome_is(&mut self, _quart: [i32; 3], _id: &str) -> Option<bool> {
        None
    }
    fn sea_level(&mut self) -> Option<i32> {
        None
    }
    /// `WorldGenRegion.ensureCanWrite`.
    fn ensure_can_write(&mut self, position: [i32; 3]) -> bool;
    /// `setBlock` with `flags`.
    fn set_block(&mut self, position: [i32; 3], state: BlockStateId, flags: i32) -> bool;
    fn height(&mut self, kind: HeightmapType, x: i32, z: i32) -> Option<i32>;
    fn seed(&mut self) -> Option<i64>;
    fn dimension(&mut self) -> Option<&str>;
    fn min_y(&mut self) -> Option<i32>;
    fn max_y(&mut self) -> Option<i32>;
    /// `BlockState.isFaceSturdy(level, pos, direction, support)` of the block at `position`;
    /// `None` where the world cannot answer (as `block_in_tag`), without ending the feature.
    fn face_sturdy(
        &mut self,
        _position: [i32; 3],
        _direction: horizon_core::geometry::Direction,
        _support: FaceSupport,
    ) -> Option<bool> {
        None
    }
    /// `BlockState.canOcclude()` of the block at `position`; `None` where the world cannot answer.
    /// A position outside the region the feature may read ends the feature, as `block` does.
    fn can_occlude(&mut self, _position: [i32; 3]) -> Option<bool> {
        None
    }
    /// `MultifaceBlock.canAttachTo` for a block at `position` with a side on `direction`
    /// (the neighbour in that direction is read); `None` where the world cannot answer.
    fn can_attach_to(
        &mut self,
        _position: [i32; 3],
        _direction: horizon_core::geometry::Direction,
    ) -> Option<bool> {
        None
    }
}

/// The support a [`ModFeatureWorld::face_sturdy`] asks for (`SupportType`; the rigid kind is
/// not backed while a feature places).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FaceSupport {
    /// The whole face (`SupportType.FULL`).
    Full,
    /// The centre post (`SupportType.CENTER`).
    Center,
}

/// The placed feature's random, in vanilla's draws.
pub trait ModFeatureRandom {
    fn next_int(&mut self) -> i32;
    /// `nextInt(bound)`; 0 for a bound below 1.
    fn next_int_bound(&mut self, bound: i32) -> i32;
    fn next_long(&mut self) -> i64;
    fn next_float(&mut self) -> f32;
    fn next_double(&mut self) -> f64;
    fn next_boolean(&mut self) -> bool;
    fn next_gaussian(&mut self) -> f64;
}

/// The installed feature types, `modid:boulder` → type. Set once, before any world opens (the
/// executable hands the mods' registrations over).
pub type ModFeatureTypes = BTreeMap<String, Arc<dyn ModFeatureType>>;

static MOD_FEATURE_TYPES: OnceLock<ModFeatureTypes> = OnceLock::new();
static EMPTY: ModFeatureTypes = BTreeMap::new();

#[cfg(test)]
thread_local! {
    /// The types a test installs, in place of the process-wide table.
    static TEST_TYPES: std::cell::Cell<Option<&'static ModFeatureTypes>> =
        const { std::cell::Cell::new(None) };
}

/// Install the process-wide table once; a second installation keeps the first.
pub fn install_mod_feature_types(types: ModFeatureTypes) -> Result<(), ModFeatureTypes> {
    MOD_FEATURE_TYPES.set(types)
}

/// The installed feature types: empty until the executable installs the mods', and a test's own
/// while one is installed.
pub fn mod_feature_types() -> &'static ModFeatureTypes {
    #[cfg(test)]
    if let Some(types) = TEST_TYPES.get() {
        return types;
    }
    MOD_FEATURE_TYPES.get().unwrap_or(&EMPTY)
}

#[cfg(test)]
/// Runs `with` over a test's own types, as the feature decoder reads them.
pub(crate) fn with_test_types<T>(types: &ModFeatureTypes, with: impl FnOnce() -> T) -> T {
    let leaked: &'static ModFeatureTypes = Box::leak(Box::new(types.clone()));
    let prev = TEST_TYPES.replace(Some(leaked));
    let out = with();
    TEST_TYPES.set(prev);
    out
}

/// A decoded mod feature in the feature graph.
#[derive(Clone)]
pub struct ModFeatureDefinition {
    id: String,
    feature: Arc<dyn ModFeature>,
}
impl std::fmt::Debug for ModFeatureDefinition {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ModFeatureDefinition")
            .field("id", &self.id)
            .finish_non_exhaustive()
    }
}
impl ModFeatureDefinition {
    /// The installed type `id`'s decoding of `json`, or `None` when no mod registered `id`.
    /// Vanilla's namespace is never a mod's.
    pub(super) fn decode(id: &str, json: &str) -> Option<Result<Self, super::DecodeError>> {
        if id.starts_with("minecraft:") {
            return None;
        }
        let ty = mod_feature_types().get(id)?;
        Some(
            ty.decode(json)
                .map(|feature| Self {
                    id: id.to_owned(),
                    feature,
                })
                .map_err(|e| super::DecodeError::Registry(format!("feature type {id}: {e}"))),
        )
    }
    /// Place through `world`; the first failed read or write, else the feature's own failure,
    /// is the result.
    pub(super) fn place<W: FeatureWorld + PlacementContext>(
        &self,
        world: &mut W,
        random: &mut impl RandomSource,
        origin: [i32; 3],
    ) -> Result<bool, FeatureExecutionError<W::Error>> {
        let mut access = Access {
            world,
            failed: None,
            journal: journal::Journal::default(),
        };
        let placed = self.feature.place(&mut access, &mut Draws(random), origin);
        match (access.failed.take(), placed) {
            (Some(error), _) => Err(error),
            (None, Ok(true)) => access.commit(),
            (None, Ok(false)) => Ok(false),
            (None, Err(reason)) => Err(FeatureExecutionError::Query(PlacementQueryError::Failed(
                format!("feature type {}: {reason}", self.id),
            ))),
        }
    }
}

/// A generic feature world behind the object-safe [`ModFeatureWorld`].
struct Access<'a, W: FeatureWorld> {
    world: &'a mut W,
    failed: Option<FeatureExecutionError<W::Error>>,
    journal: journal::Journal,
}
impl<W: FeatureWorld> Access<'_, W> {
    fn world<T>(&mut self, result: Result<T, W::Error>) -> Option<T> {
        result
            .map_err(|e| self.fail(FeatureExecutionError::Basic(FeatureError::World(e))))
            .ok()
    }
    fn query<T>(&mut self, result: Result<T, PlacementQueryError>) -> Option<T> {
        result
            .map_err(|e| self.fail(FeatureExecutionError::Query(e)))
            .ok()
    }
    /// A query this world may not answer at all: `Unavailable` answers `None` without ending
    /// the feature; any other failure ends it, as a read's does.
    fn optional<T>(&mut self, result: Result<T, PlacementQueryError>) -> Option<T> {
        match result {
            Err(PlacementQueryError::Unavailable) => None,
            result => self.query(result),
        }
    }
    fn read_optional<T>(
        &mut self,
        read: impl FnOnce(&mut W) -> Result<T, PlacementQueryError>,
    ) -> Option<T> {
        if self.failed.is_some() {
            return None;
        }
        match read(self.world) {
            Err(PlacementQueryError::Unavailable) => None,
            result => self.query(result),
        }
    }
    fn fail(&mut self, error: FeatureExecutionError<W::Error>) {
        self.failed.get_or_insert(error);
    }
}
impl<W: FeatureWorld + PlacementContext> ModFeatureWorld for Access<'_, W> {
    fn failed(&self) -> bool {
        self.failed.is_some()
    }
    fn block_entity(&mut self, position: [i32; 3], nbt: horizon_core::nbt::Compound) -> bool {
        self.stage_entity(position, nbt)
    }
    fn registry(&self) -> Option<&BlockRegistry> {
        self.world.block_registry()
    }
    fn block(&mut self, position: [i32; 3]) -> Option<BlockStateId> {
        if self.failed.is_some() {
            return None;
        }
        if let Some(state) = self.staged_block(position) {
            return Some(state);
        }
        let result = self.world.block(position);
        self.world(result)
    }
    fn block_in_tag(&mut self, position: [i32; 3], tag: &str) -> Option<bool> {
        if !self.failed()
            && let Some(state) = self.staged_block(position)
        {
            return self.sink().in_tag(state, tag);
        }
        self.read_optional(|world| world.block_matches_tag(position, tag))
    }
    fn noise_biome_is(&mut self, quart: [i32; 3], id: &str) -> Option<bool> {
        self.read_optional(|world| world.noise_biome_is(quart, id))
    }
    fn sea_level(&mut self) -> Option<i32> {
        self.read_optional(PlacementContext::sea_level)
    }
    fn biome(&mut self, position: [i32; 3]) -> Option<&str> {
        if self.failed.is_some() {
            return None;
        }
        let id = match self.world.biome_identity(position) {
            // A world with no biomes to ask answers nothing, without ending the feature.
            Err(PlacementQueryError::Unavailable) => return None,
            result => self.query(result)?,
        };
        self.world.biome_name(id)
    }
    fn ensure_can_write(&mut self, position: [i32; 3]) -> bool {
        matches!(
            self.target(position),
            Some(journal::Target::Live | journal::Target::Proto | journal::Target::Ignored)
        )
    }
    fn set_block(&mut self, position: [i32; 3], state: BlockStateId, flags: i32) -> bool {
        self.stage(position, state, flags)
    }
    fn height(&mut self, kind: HeightmapType, x: i32, z: i32) -> Option<i32> {
        if self.failed.is_some() {
            return None;
        }
        let result = self.world.height(kind, x, z);
        let base = self.query(result)?;
        self.staged_height(kind, x, z, base)
    }
    fn seed(&mut self) -> Option<i64> {
        if self.failed.is_some() {
            return None;
        }
        let result = self.world.world_seed();
        self.optional(result)
    }
    fn dimension(&mut self) -> Option<&str> {
        if self.failed() {
            return None;
        }
        match self.world.dimension() {
            Ok(id) => Some(id),
            Err(PlacementQueryError::Unavailable) => None,
            Err(error) => {
                self.failed = Some(FeatureExecutionError::Query(error));
                None
            }
        }
    }
    fn min_y(&mut self) -> Option<i32> {
        if self.failed.is_some() {
            return None;
        }
        let result = PlacementContext::min_y(self.world);
        self.optional(result)
    }
    fn max_y(&mut self) -> Option<i32> {
        if self.failed.is_some() {
            return None;
        }
        let result = PlacementContext::max_y(self.world);
        self.optional(result)
    }
    fn face_sturdy(
        &mut self,
        position: [i32; 3],
        direction: horizon_core::geometry::Direction,
        support: FaceSupport,
    ) -> Option<bool> {
        if self.failed.is_some() {
            return None;
        }
        if let Some(state) = self.staged_block(position) {
            let result = self.sink().sturdy(position, state, direction, support);
            return self.optional(result);
        }
        let result = match support {
            FaceSupport::Full => self.world.face_sturdy(position, direction),
            FaceSupport::Center => self.world.center_sturdy(position, direction),
        };
        self.optional(result)
    }
    fn can_occlude(&mut self, position: [i32; 3]) -> Option<bool> {
        if self.failed.is_some() {
            return None;
        }
        let state = self.block(position)?;
        let result = self.world.can_occlude(state);
        self.optional(result)
    }
    fn can_attach_to(
        &mut self,
        position: [i32; 3],
        direction: horizon_core::geometry::Direction,
    ) -> Option<bool> {
        if self.failed.is_some() {
            return None;
        }
        let step = direction.normal();
        let neighbour = std::array::from_fn(|i| position[i].wrapping_add(step[i]));
        if let Some(state) = self.staged_block(neighbour) {
            let result = self.sink().attaches(neighbour, state, direction);
            return self.optional(result);
        }
        let result = self.world.attachment_at(position, direction);
        self.optional(result)
    }
}

/// A generic random behind the object-safe [`ModFeatureRandom`].
pub(super) struct Draws<'a, R: RandomSource>(pub(super) &'a mut R);
impl<R: RandomSource> ModFeatureRandom for Draws<'_, R> {
    fn next_int(&mut self) -> i32 {
        self.0.next_int()
    }
    fn next_int_bound(&mut self, bound: i32) -> i32 {
        self.0.next_int_bound(bound).unwrap_or(0)
    }
    fn next_long(&mut self) -> i64 {
        self.0.next_long()
    }
    fn next_float(&mut self) -> f32 {
        self.0.next_float()
    }
    fn next_double(&mut self) -> f64 {
        self.0.next_double()
    }
    fn next_boolean(&mut self) -> bool {
        self.0.next_boolean()
    }
    fn next_gaussian(&mut self) -> f64 {
        self.0.next_gaussian()
    }
}

#[cfg(test)]
mod tests {
    use super::super::{
        anchor::WorldGenerationContext, block_feature::FeatureBlockBindings,
        feature_graph::PlacedFeatureDefinition,
    };
    use super::*;
    use horizon_core::random::LegacyRandom;
    use std::collections::BTreeSet;

    /// `{"type": "testmod:column", "height": h}`: h blocks of the placing world's stone, from
    /// the heightmap's surface at the origin up, leaning by one draw of `nextInt(4)`.
    struct Column;
    struct Placed {
        height: i32,
    }
    impl ModFeatureType for Column {
        fn decode(&self, json: &str) -> Result<Arc<dyn ModFeature>, String> {
            let value: serde_json::Value = serde_json::from_str(json).map_err(|e| e.to_string())?;
            Ok(Arc::new(Placed {
                height: value["height"].as_i64().ok_or("no height")? as i32,
            }))
        }
    }
    impl ModFeature for Placed {
        fn place(
            &self,
            world: &mut dyn ModFeatureWorld,
            random: &mut dyn ModFeatureRandom,
            [x, _, z]: [i32; 3],
        ) -> Result<bool, String> {
            let stone = world
                .registry()
                .and_then(|registry| registry.default_state("minecraft:stone"))
                .ok_or("no stone in the placing world")?;
            let Some(ground) = world.height(HeightmapType::WorldSurfaceWg, x, z) else {
                return Ok(false);
            };
            let lean = random.next_int_bound(4);
            let mut placed = false;
            for dy in 0..self.height {
                let pos = [x + lean, ground + dy, z];
                if world.block(pos).is_some() {
                    placed |= world.set_block(pos, stone, 3);
                }
            }
            Ok(placed)
        }
    }

    fn registry() -> &'static BlockRegistry {
        Box::leak(Box::new(
            BlockRegistry::from_facts_json(
                br#"{"states":[["air",true,false,"","minecraft:air"],["air",true,false,"","minecraft:cave_air"],["air",true,false,"","minecraft:void_air"],["stone",false,false,"","minecraft:stone"]],"defaults":{"minecraft:air":0,"minecraft:cave_air":1,"minecraft:void_air":2,"minecraft:stone":3}}"#
                    .as_slice(),
            )
            .unwrap(),
        ))
    }

    /// A world of air with its surface at 64; reads at or above `fails_at_y` fail.
    struct World {
        registry: &'static BlockRegistry,
        writes: Vec<([i32; 3], BlockStateId, i32)>,
        fails_at_y: i32,
    }
    impl FeatureWorld for World {
        type Error = String;
        fn mod_feature_sink(&mut self) -> Option<&mut dyn journal::Sink<Error = String>> {
            Some(self)
        }
        fn block(&mut self, position: [i32; 3]) -> Result<BlockStateId, String> {
            if position[1] >= self.fails_at_y {
                return Err(format!("no chunk at {position:?}"));
            }
            Ok(BlockStateId(0))
        }
        fn set_block(
            &mut self,
            position: [i32; 3],
            state: BlockStateId,
            flags: i32,
        ) -> Result<bool, String> {
            self.writes.push((position, state, flags));
            Ok(true)
        }
    }
    impl journal::Sink for World {
        type Error = String;

        fn stored_column(&self, x: i32, z: i32) -> (i32, i32) {
            (x.rem_euclid(16), z.rem_euclid(16))
        }

        fn target(&mut self, at: [i32; 3]) -> Result<journal::Target, String> {
            self.block(at)?;
            Ok(journal::Target::Proto)
        }

        fn commit(&mut self, edits: Vec<journal::Edit>) -> Result<(), String> {
            for edit in edits {
                let journal::Edit::Block(at, state, flags) = edit else {
                    panic!("unexpected entity");
                };
                self.set_block(at, state, flags)?;
            }
            Ok(())
        }

        fn opaque(&self, _: HeightmapType, state: BlockStateId) -> bool {
            state == BlockStateId(3)
        }

        fn in_tag(&self, state: BlockStateId, tag: &str) -> Option<bool> {
            Some(tag == "test:stone" && state == BlockStateId(3))
        }

        fn sturdy(
            &mut self,
            _: [i32; 3],
            state: BlockStateId,
            _: horizon_core::geometry::Direction,
            _: FaceSupport,
        ) -> Result<bool, PlacementQueryError> {
            Ok(state == BlockStateId(3))
        }

        fn attaches(
            &mut self,
            _: [i32; 3],
            state: BlockStateId,
            _: horizon_core::geometry::Direction,
        ) -> Result<bool, PlacementQueryError> {
            Ok(state == BlockStateId(3))
        }
    }

    #[test]
    fn only_a_success_publishes_the_ordered_writes_seen_by_the_callback() {
        use horizon_core::geometry::Direction;
        struct Change(Result<bool, String>);
        impl ModFeature for Change {
            fn place(
                &self,
                world: &mut dyn ModFeatureWorld,
                _: &mut dyn ModFeatureRandom,
                at: [i32; 3],
            ) -> Result<bool, String> {
                let stone = BlockStateId(3);
                let air = BlockStateId(0);
                assert_eq!(world.block(at), Some(air));
                assert!(world.set_block(at, stone, 2));
                assert_eq!(world.block(at), Some(stone));
                assert_eq!(world.height(HeightmapType::WorldSurface, 2, 4), Some(73));
                assert_eq!(world.block([18, 72, -12]), Some(stone));
                assert_eq!(world.height(HeightmapType::WorldSurface, 18, -12), Some(73));
                assert_eq!(world.block_in_tag(at, "test:stone"), Some(true));
                assert_eq!(
                    world.face_sturdy(at, Direction::Up, FaceSupport::Full),
                    Some(true)
                );
                assert_eq!(world.can_attach_to([2, 73, 4], Direction::Down), Some(true));
                assert!(world.set_block(at, air, 260));
                assert_eq!(world.block(at), Some(air));
                assert_eq!(world.block_in_tag(at, "test:stone"), Some(false));
                assert_eq!(world.height(HeightmapType::WorldSurface, 2, 4), Some(64));
                // Remove the previous surface and expose a lower staged block.
                assert!(world.set_block([2, 55, 4], stone, 2));
                assert!(world.set_block([18, 63, -12], air, 2));
                assert_eq!(world.height(HeightmapType::WorldSurface, 2, 4), Some(56));
                self.0.clone()
            }
        }
        let mut world = World {
            registry: registry(),
            writes: Vec::new(),
            fails_at_y: i32::MAX,
        };
        let at = [2, 72, 4];
        for answer in [Ok(false), Err("broken".to_owned()), Ok(true)] {
            let feature = ModFeatureDefinition {
                id: "test:change".to_owned(),
                feature: Arc::new(Change(answer.clone())),
            };
            let result = feature.place(&mut world, &mut LegacyRandom::new(0), at);
            let committed = answer == Ok(true);
            match answer {
                Ok(placed) => assert_eq!(result.unwrap(), placed),
                Err(message) => assert!(matches!(result, Err(FeatureExecutionError::Query(
                    PlacementQueryError::Failed(e)
                )) if e.contains(&message))),
            }
            if committed {
                assert_eq!(
                    world.writes,
                    [
                        (at, BlockStateId(3), 2),
                        (at, BlockStateId(0), 260),
                        ([2, 55, 4], BlockStateId(3), 2),
                        ([18, 63, -12], BlockStateId(0), 2)
                    ]
                );
            } else {
                assert!(world.writes.is_empty());
            }
        }
    }

    impl PlacementContext for World {
        fn generation(&self) -> WorldGenerationContext {
            WorldGenerationContext::new(-64, 384, 63)
        }
        fn block_registry(&self) -> Option<&BlockRegistry> {
            Some(self.registry)
        }
        fn min_y(&mut self) -> Result<i32, PlacementQueryError> {
            Ok(-64)
        }
        fn sea_level(&mut self) -> Result<i32, PlacementQueryError> {
            Ok(63)
        }
        fn max_y(&mut self) -> Result<i32, PlacementQueryError> {
            Ok(319)
        }
        fn world_seed(&mut self) -> Result<i64, PlacementQueryError> {
            Ok(42)
        }
        fn height(&mut self, _: HeightmapType, _: i32, _: i32) -> Result<i32, PlacementQueryError> {
            Ok(64)
        }
    }

    #[test]
    fn missing_palette_keeps_placement_live_but_a_refused_read_ends_it() {
        let mut world = World {
            registry: registry(),
            writes: Vec::new(),
            fails_at_y: 66,
        };
        let mut access = Access {
            world: &mut world,
            failed: None,
            journal: journal::Journal::default(),
        };
        assert_eq!(access.noise_biome_is([-1, 16, 0], "minecraft:plains"), None);
        assert_eq!(access.sea_level(), Some(63));
        assert!(access.set_block([0, 64, 0], BlockStateId(3), 3));
        assert_eq!(access.block([0, 66, 0]), None);
        assert_eq!(access.sea_level(), None);
        assert!(!access.set_block([0, 65, 0], BlockStateId(3), 3));
        assert!(world.writes.is_empty());
    }

    fn types() -> ModFeatureTypes {
        BTreeMap::from([(
            "testmod:column".to_owned(),
            Arc::new(Column) as Arc<dyn ModFeatureType>,
        )])
    }

    /// A placed feature whose `"type"` a registered mod type answers decodes into it and places
    /// through the world the graph places in: the world's registry, `Feature.setBlock`'s
    /// flags, the placed feature's random, the world's heightmap.
    #[test]
    fn a_placed_feature_of_a_mod_type_places_by_the_mods_code() {
        let registry = registry();
        let bindings = FeatureBlockBindings::new(registry, BTreeSet::new()).unwrap();
        let placed = with_test_types(&types(), || {
            PlacedFeatureDefinition::from_json_with_blocks(
                r#"{"feature":{"type":"testmod:column","height":2},"placement":[]}"#,
                &bindings,
            )
        })
        .unwrap();
        let mut world = World {
            registry,
            writes: Vec::new(),
            fails_at_y: i32::MAX,
        };
        let mut random = LegacyRandom::new(5);
        let lean = LegacyRandom::new(5).next_int_bound(4).unwrap();
        // The vanilla feature blocks, which the mod feature doesn't use.
        let blocks = super::super::feature::FeatureBlocks {
            air: BlockStateId(0),
            stone: BlockStateId(3),
            cobblestone: BlockStateId(3),
            end_stone: BlockStateId(3),
            obsidian: BlockStateId(3),
        };
        let result = placed.place(&mut world, &mut random, [3, 90, -2], blocks);
        assert!(result.unwrap());
        let stone = BlockStateId(3);
        assert_eq!(
            world.writes,
            [
                ([3 + lean, 64, -2], stone, 3),
                ([3 + lean, 65, -2], stone, 3)
            ]
        );
    }

    /// With no type registered under the id, the feature JSON stays undecoded, as before; a
    /// type's refusal comes back naming the type; a mod type is never asked for a vanilla id.
    #[test]
    fn unknown_refused_and_vanilla_ids_do_not_decode_as_mod_features() {
        let registry = registry();
        let bindings = FeatureBlockBindings::new(registry, BTreeSet::new()).unwrap();
        let decode = |json: &str| {
            use super::super::feature_graph::FeatureDefinition;
            FeatureDefinition::from_json_with_blocks(json, &bindings)
        };
        assert!(decode(r#"{"type":"testmod:column","height":1}"#).is_err());
        let mut types = types();
        types.insert("minecraft:end_island".to_owned(), Arc::new(Column));
        with_test_types(&types, || {
            let refused = decode(r#"{"type":"testmod:column"}"#).unwrap_err();
            assert!(
                refused
                    .to_string()
                    .contains("feature type testmod:column: no height"),
                "{refused}"
            );
            assert!(matches!(
                decode(r#"{"type":"minecraft:end_island"}"#),
                Ok(super::super::feature_graph::FeatureDefinition::Basic(_))
            ));
        });
    }

    /// A read that fails ends the feature: later reads answer nothing, later writes are not
    /// made, and the placement's result is the world's error, as a vanilla feature's is. A
    /// feature's own failure is the placement's error, naming the type.
    #[test]
    fn a_failed_read_or_a_features_own_failure_is_the_placements_error() {
        let feature = ModFeatureDefinition {
            id: "testmod:column".into(),
            feature: Column.decode(r#"{"height":4}"#).unwrap(),
        };
        let mut world = World {
            registry: registry(),
            writes: Vec::new(),
            fails_at_y: 66,
        };
        let result = feature.place(&mut world, &mut LegacyRandom::new(5), [0, 0, 0]);
        assert!(
            matches!(
                result,
                Err(FeatureExecutionError::Basic(FeatureError::World(ref e))) if e.contains("66")
            ),
            "{result:?}"
        );
        assert!(world.writes.is_empty());

        // A world whose registry has no stone: the feature refuses, writing nothing.
        let empty = Box::leak(Box::new(
            BlockRegistry::from_facts_json(
                br#"{"states":[["air",true,false,"","minecraft:air"]],"defaults":{"minecraft:air":0}}"#
                    .as_slice(),
            )
            .unwrap(),
        ));
        let mut world = World {
            registry: empty,
            writes: Vec::new(),
            fails_at_y: i32::MAX,
        };
        let result = feature.place(&mut world, &mut LegacyRandom::new(5), [0, 0, 0]);
        assert!(
            matches!(
                result,
                Err(FeatureExecutionError::Query(PlacementQueryError::Failed(ref e)))
                    if e == "feature type testmod:column: no stone in the placing world"
            ),
            "{result:?}"
        );
        assert!(world.writes.is_empty());
    }

    #[test]
    fn biome_queries_resolve_names_and_handle_unavailable_or_failed_reads() {
        use super::super::biome::BiomeId;

        struct BiomeProbe(std::sync::Mutex<Option<Option<String>>>);
        impl ModFeature for BiomeProbe {
            fn place(
                &self,
                world: &mut dyn ModFeatureWorld,
                _: &mut dyn ModFeatureRandom,
                origin: [i32; 3],
            ) -> Result<bool, String> {
                let biome = world.biome(origin).map(str::to_owned);
                *self.0.lock().unwrap() = Some(biome.clone());
                Ok(biome.is_some())
            }
        }

        enum Mode {
            Known,
            Unavailable,
            Failed,
        }
        struct BiomeWorld(Mode);
        impl FeatureWorld for BiomeWorld {
            type Error = String;
            fn block(&mut self, _: [i32; 3]) -> Result<BlockStateId, String> {
                Ok(BlockStateId(0))
            }
            fn set_block(&mut self, _: [i32; 3], _: BlockStateId, _: i32) -> Result<bool, String> {
                Ok(true)
            }
        }
        impl PlacementContext for BiomeWorld {
            fn generation(&self) -> WorldGenerationContext {
                WorldGenerationContext::new(-64, 384, 63)
            }
            fn min_y(&mut self) -> Result<i32, PlacementQueryError> {
                Ok(-64)
            }
            fn height(
                &mut self,
                _: HeightmapType,
                _: i32,
                _: i32,
            ) -> Result<i32, PlacementQueryError> {
                Ok(64)
            }
            fn biome_identity(&mut self, _: [i32; 3]) -> Result<BiomeId, PlacementQueryError> {
                match self.0 {
                    Mode::Known => Ok(BiomeId(1)),
                    Mode::Unavailable => Err(PlacementQueryError::Unavailable),
                    Mode::Failed => Err(PlacementQueryError::Failed("outside region".into())),
                }
            }
            fn biome_name(&self, biome: BiomeId) -> Option<&str> {
                (biome == BiomeId(1)).then_some("minecraft:plains")
            }
        }

        let probe = Arc::new(BiomeProbe(std::sync::Mutex::new(None)));
        let feature = ModFeatureDefinition {
            id: "testmod:biome_probe".into(),
            feature: probe.clone(),
        };

        let mut world = BiomeWorld(Mode::Known);
        assert!(
            feature
                .place(&mut world, &mut LegacyRandom::new(1), [1, 64, 2])
                .unwrap()
        );
        assert_eq!(
            *probe.0.lock().unwrap(),
            Some(Some("minecraft:plains".to_owned()))
        );

        let mut world = BiomeWorld(Mode::Unavailable);
        assert!(
            !feature
                .place(&mut world, &mut LegacyRandom::new(1), [1, 64, 2])
                .unwrap()
        );
        assert_eq!(*probe.0.lock().unwrap(), Some(None));

        let mut world = BiomeWorld(Mode::Failed);
        let result = feature.place(&mut world, &mut LegacyRandom::new(1), [1, 64, 2]);
        assert!(
            matches!(
                result,
                Err(FeatureExecutionError::Query(PlacementQueryError::Failed(ref e)))
                    if e == "outside region"
            ),
            "{result:?}"
        );
    }

    /// `TerrainRegion` carries both `world_seed` and `dimension` into `ModFeatureWorld`, returning
    /// `None` when unset without failing placement.
    #[test]
    fn terrain_region_forwards_dimension_and_seed_to_mod_features() {
        use super::super::{
            feature_region::{TerrainFeatureAccess, TerrainRegion},
            terrain::{TerrainBlockStates, TerrainChunk},
        };
        use crate::heightmap::HeightmapState;
        use horizon_core::position::ChunkPos;
        use std::sync::Mutex;

        #[derive(Clone, Copy)]
        struct SimpleState(bool);
        impl HeightmapState for SimpleState {
            fn is_air(self) -> bool {
                !self.0
            }
            fn is_air_block(self) -> bool {
                !self.0
            }
            fn has_fluid(self) -> bool {
                false
            }
            fn blocks_motion_in_heightmap(self) -> bool {
                self.0
            }
            fn blocks_motion_in_heightmap_no_leaves(self) -> bool {
                self.0
            }
        }
        struct SimpleStates;
        impl TerrainBlockStates for SimpleStates {
            type State = SimpleState;
            fn heightmap_state(&self, id: BlockStateId) -> Self::State {
                SimpleState(id.0 != 0)
            }
        }

        struct Recorder(Arc<Mutex<Vec<(Option<String>, Option<i64>)>>>);
        impl ModFeature for Recorder {
            fn place(
                &self,
                world: &mut dyn ModFeatureWorld,
                _: &mut dyn ModFeatureRandom,
                _: [i32; 3],
            ) -> Result<bool, String> {
                self.0
                    .lock()
                    .unwrap()
                    .push((world.dimension().map(str::to_owned), world.seed()));
                Ok(true)
            }
        }

        let seen = Arc::new(Mutex::new(Vec::new()));
        let feature = ModFeatureDefinition {
            id: "testmod:record".into(),
            feature: Arc::new(Recorder(seen.clone())),
        };
        let registry = registry();
        let make_region = || {
            let chunk =
                TerrainChunk::new(ChunkPos::new(0, 0), -64, 384, registry, SimpleStates).unwrap();
            TerrainRegion::new(vec![chunk], WorldGenerationContext::new(-64, 384, 63)).unwrap()
        };

        fn no_write(
            _: &mut TerrainRegion<'_, SimpleStates>,
            _: [i32; 3],
            _: BlockStateId,
            _: i32,
        ) -> Result<bool, super::super::feature_region::RegionError> {
            Ok(false)
        }

        let mut unset = make_region();
        let mut access = TerrainFeatureAccess::new(&mut unset, no_write);
        assert!(
            feature
                .place(&mut access, &mut LegacyRandom::new(1), [0, 64, 0])
                .unwrap()
        );
        let mut overworld = make_region()
            .with_world_seed(1234)
            .with_dimension("minecraft:overworld");
        let mut access = TerrainFeatureAccess::new(&mut overworld, no_write);
        assert!(
            feature
                .place(&mut access, &mut LegacyRandom::new(1), [0, 64, 0])
                .unwrap()
        );
        let mut nether = make_region()
            .with_world_seed(5678)
            .with_dimension("minecraft:the_nether");
        let mut access = TerrainFeatureAccess::new(&mut nether, no_write);
        assert!(
            feature
                .place(&mut access, &mut LegacyRandom::new(1), [0, 64, 0])
                .unwrap()
        );

        assert_eq!(
            *seen.lock().unwrap(),
            vec![
                (None, None),
                (Some("minecraft:overworld".to_owned()), Some(1234)),
                (Some("minecraft:the_nether".to_owned()), Some(5678)),
            ]
        );
    }

    /// `seed`, `min_y`, `max_y` as a feature sees them, before and after a read fails.
    type Answers = (Option<i64>, Option<i32>, Option<i32>);

    /// Reads the world's seed and height bounds, then a block at y 80, then the seed and
    /// bounds again, keeping what each answered.
    struct ReadsAround(std::sync::Mutex<Vec<Answers>>);
    impl ModFeature for ReadsAround {
        fn place(
            &self,
            world: &mut dyn ModFeatureWorld,
            _: &mut dyn ModFeatureRandom,
            _: [i32; 3],
        ) -> Result<bool, String> {
            let mut answers = self.0.lock().unwrap();
            answers.push((world.seed(), world.min_y(), world.max_y()));
            world.block([0, 80, 0]);
            answers.push((world.seed(), world.min_y(), world.max_y()));
            Ok(true)
        }
    }

    /// Once a read has failed, the seed and height bounds answer nothing, as every other read
    /// does; before it, they answer the world's.
    #[test]
    fn the_seed_and_bounds_answer_nothing_after_a_failed_read() {
        let reads = Arc::new(ReadsAround(std::sync::Mutex::new(Vec::new())));
        let feature = ModFeatureDefinition {
            id: "testmod:reads".into(),
            feature: reads.clone(),
        };
        let mut world = World {
            registry: registry(),
            writes: Vec::new(),
            fails_at_y: 66,
        };
        let result = feature.place(&mut world, &mut LegacyRandom::new(5), [0, 0, 0]);
        assert!(
            matches!(
                result,
                Err(FeatureExecutionError::Basic(FeatureError::World(_)))
            ),
            "{result:?}"
        );
        assert_eq!(
            *reads.0.lock().unwrap(),
            [(Some(42), Some(-64), Some(319)), (None, None, None)]
        );
    }

    /// A feature that asks the world what the neighbours support and writes a stone at a column
    /// per answer: x + 0 for yes, x + 1 for no, x + 2 for no answer.
    struct Asks;
    impl ModFeature for Asks {
        fn place(
            &self,
            world: &mut dyn ModFeatureWorld,
            _: &mut dyn ModFeatureRandom,
            [x, y, z]: [i32; 3],
        ) -> Result<bool, String> {
            use horizon_core::geometry::Direction::{East, North, Up, West};
            let stone = world
                .registry()
                .and_then(|r| r.default_state("minecraft:stone"));
            let stone = stone.ok_or("no stone")?;
            let answers = [
                world.face_sturdy([x, y, z], North, FaceSupport::Full),
                world.face_sturdy([x, y, z], North, FaceSupport::Center),
                world.face_sturdy([x, y, z], Up, FaceSupport::Center),
                world.can_attach_to([x, y, z], West),
                world.can_attach_to([x, y, z], East),
            ];
            for (i, answer) in answers.into_iter().enumerate() {
                let dx = match answer {
                    Some(true) => 0,
                    Some(false) => 1,
                    None => 2,
                };
                world.set_block([x + dx, y + i as i32, z], stone, 3);
            }
            Ok(true)
        }
    }

    /// A world whose neighbour at the origin has a full north face, no centre post on its north
    /// face but one on top, and attaches a vine on its west side only.
    struct Supporting(World);
    impl FeatureWorld for Supporting {
        type Error = String;
        fn mod_feature_sink(&mut self) -> Option<&mut dyn journal::Sink<Error = String>> {
            Some(&mut self.0)
        }
        fn block(&mut self, position: [i32; 3]) -> Result<BlockStateId, String> {
            self.0.block(position)
        }
        fn set_block(&mut self, p: [i32; 3], s: BlockStateId, f: i32) -> Result<bool, String> {
            self.0.set_block(p, s, f)
        }
    }
    impl PlacementContext for Supporting {
        fn generation(&self) -> WorldGenerationContext {
            self.0.generation()
        }
        fn block_registry(&self) -> Option<&BlockRegistry> {
            self.0.block_registry()
        }
        fn min_y(&mut self) -> Result<i32, PlacementQueryError> {
            Ok(-64)
        }
        fn max_y(&mut self) -> Result<i32, PlacementQueryError> {
            Ok(319)
        }
        fn world_seed(&mut self) -> Result<i64, PlacementQueryError> {
            Ok(42)
        }
        fn height(&mut self, _: HeightmapType, _: i32, _: i32) -> Result<i32, PlacementQueryError> {
            Ok(64)
        }
        fn face_sturdy(
            &mut self,
            _: [i32; 3],
            direction: horizon_core::geometry::Direction,
        ) -> Result<bool, PlacementQueryError> {
            Ok(direction == horizon_core::geometry::Direction::North)
        }
        fn center_sturdy(
            &mut self,
            _: [i32; 3],
            direction: horizon_core::geometry::Direction,
        ) -> Result<bool, PlacementQueryError> {
            Ok(direction == horizon_core::geometry::Direction::Up)
        }
        fn attachment_at(
            &mut self,
            _: [i32; 3],
            direction: horizon_core::geometry::Direction,
        ) -> Result<bool, PlacementQueryError> {
            Ok(direction == horizon_core::geometry::Direction::West)
        }
        fn can_occlude(&mut self, state: BlockStateId) -> Result<bool, PlacementQueryError> {
            Ok(state == BlockStateId(0))
        }
    }

    /// Writes a stone at x + 0 when the block at the origin occludes, x + 1 when not, x + 2
    /// when the world cannot say.
    struct AsksOcclude;
    impl ModFeature for AsksOcclude {
        fn place(
            &self,
            world: &mut dyn ModFeatureWorld,
            _: &mut dyn ModFeatureRandom,
            [x, y, z]: [i32; 3],
        ) -> Result<bool, String> {
            let stone = world
                .registry()
                .and_then(|r| r.default_state("minecraft:stone"));
            let stone = stone.ok_or("no stone")?;
            let dx = match world.can_occlude([x, y, z]) {
                Some(true) => 0,
                Some(false) => 1,
                None => 2,
            };
            world.set_block([x + dx, y, z], stone, 3);
            Ok(true)
        }
    }

    /// A mod feature reads `BlockState.canOcclude()` of a block through the placement context;
    /// a world that cannot answer gives no answer and the feature goes on.
    #[test]
    fn a_mod_feature_asks_whether_a_block_occludes() {
        let feature = ModFeatureDefinition {
            id: "testmod:occ".into(),
            feature: Arc::new(AsksOcclude),
        };
        let fresh = || World {
            registry: registry(),
            writes: Vec::new(),
            fails_at_y: i32::MAX,
        };
        let mut world = Supporting(fresh());
        assert!(
            feature
                .place(&mut world, &mut LegacyRandom::new(5), [10, 70, 0])
                .unwrap()
        );
        assert_eq!(world.0.writes[0].0, [10, 70, 0]); // air is the fake world's occluding block
        let mut world = fresh();
        assert!(
            feature
                .place(&mut world, &mut LegacyRandom::new(5), [10, 70, 0])
                .unwrap()
        );
        assert_eq!(world.writes[0].0, [12, 70, 0]);
    }

    /// A mod feature reads whether a neighbour's face is sturdy (full or centre support) and
    /// whether a vine can attach to it, through the same placement queries vanilla's own
    /// features use; a world that cannot answer gives no answer, and the feature goes on.
    #[test]
    fn a_mod_feature_asks_face_support_and_vine_attachment_of_the_world() {
        let feature = ModFeatureDefinition {
            id: "testmod:asks".into(),
            feature: Arc::new(Asks),
        };
        let stone = BlockStateId(3);
        let fresh = || World {
            registry: registry(),
            writes: Vec::new(),
            fails_at_y: i32::MAX,
        };
        let mut world = Supporting(fresh());
        let placed = feature.place(&mut world, &mut LegacyRandom::new(5), [10, 70, 0]);
        assert!(placed.unwrap());
        assert_eq!(
            world.0.writes,
            [
                ([10, 70, 0], stone, 3), // full north: yes
                ([11, 71, 0], stone, 3), // centre north: no
                ([10, 72, 0], stone, 3), // centre up: yes
                ([10, 73, 0], stone, 3), // attach west: yes
                ([11, 74, 0], stone, 3), // attach east: no
            ]
        );

        // The plain test world answers none of these (`Unavailable`): no answer, and the
        // feature is not ended, so every write still happens.
        let mut world = fresh();
        let placed = feature.place(&mut world, &mut LegacyRandom::new(5), [10, 70, 0]);
        assert!(placed.unwrap());
        let xs: Vec<i32> = world.writes.iter().map(|w| w.0[0]).collect();
        assert_eq!(xs, [12; 5]);
    }
}
