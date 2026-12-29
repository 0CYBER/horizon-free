use crate::*;

/// Read-only level services, like vanilla's `LevelReader`.
///
/// A level host cannot be used as a game host:
/// ```compile_fail
/// use mod_api::{Host, LevelHost};
/// fn game(_: &dyn Host) {}
/// fn level(host: &dyn LevelHost) { game(host); }
/// ```
/// ```compile_fail
/// use mod_api::{ClientHost, LevelHost, ServerHost};
/// fn server(_: &mut dyn ServerHost) {}
/// fn client(_: &dyn ClientHost) {}
/// fn level(host: &mut dyn LevelHost) { server(host); client(host); }
/// ```
/// A client-side level cannot write:
/// ```compile_fail
/// use mod_api::LevelSide;
/// fn write(side: LevelSide<'_>) {
///     if let LevelSide::Client(level) = side { level.set_block_property([0, 0, 0], "a", "b", 0); }
/// }
/// ```
pub trait LevelHost {
    /// `BlockState.isFaceSturdy(level, pos, face, support)` of the block at `pos`: whether its
    /// `face` gives `support` (a full face, a centre post as a lantern or torch needs, a rigid
    /// rim), from its shape in this level (slabs and stairs by state, dynamic shapes with their
    /// block entity). None when the level cannot answer (unloaded, or a level view without
    /// shapes): decide as if unsupported, or from the state.
    fn face_sturdy(
        &self,
        _pos: [i32; 3],
        _face: crate::BlockFace,
        _support: crate::SupportType,
    ) -> Option<bool> {
        None
    }
    /// `BlockState.isSolidRender(level, pos)` of the block at `pos`: an opaque full cube that
    /// hides the faces beside it (stone yes; glass, leaves, ice and slabs no). Differs from a
    /// full face ([`face_sturdy`](Self::face_sturdy)): glass has one but is not solid-render.
    /// None when the level cannot answer (unloaded, or a level view without block facts).
    fn is_solid_render(&self, _pos: [i32; 3]) -> Option<bool> {
        None
    }
    /// Read a block entity's saved data without identity metadata from this level.
    /// Stale generations and handles from another level or world return None.
    fn block_entity_data(&self, _entity: crate::BlockEntityRef) -> Option<crate::Compound> {
        None
    }
    /// Read the block entity at `pos` as saved data without identity metadata.
    /// None when no block entity is there, the position is unloaded, or this view cannot read one.
    fn block_entity_data_at(&self, _pos: [i32; 3]) -> Option<crate::Compound> {
        None
    }

    /// Read an owned block state through the level's engine read.
    /// Out-of-height or unloaded engine reads retain vanilla's air as `Some(air)`.
    /// Returns `None` when the owning state index is unavailable or refuses the state;
    /// this never substitutes an air state for a failed conversion.
    fn block_state(&self, _pos: [i32; 3]) -> Option<BlockState> {
        None
    }
    /// The block `state` is a state of (`BlockState.getBlock()`): `mymod:shaft`. None for an
    /// unknown state.
    fn state_block(&self, _state: BlockState) -> Option<&str> {
        unimplemented!("LevelHost::state_block")
    }
    /// Property `key` of block state `state` (a machine's `facing`), if it has one. A registry
    /// lookup, no access to the world: cheap even from a hook that only gets a `LevelHost`
    /// (`block_signal`, `is_signal_source`). None for an unknown state or a property it doesn't
    /// have.
    fn state_property(&self, _state: BlockState, _key: &str) -> Option<&str> {
        unimplemented!("LevelHost::state_property")
    }
    /// Parse a block name and properties as `BlockStateParser.parseForBlock`; None for invalid input or unavailable context.
    fn block_state_id(&self, _name: &str) -> Option<BlockState> {
        unimplemented!("LevelHost::block_state_id")
    }
    /// The block's default state (`Block.defaultBlockState`), or None for an unknown block.
    fn block_state_default(&self, _block: BlockKey) -> Option<BlockState> {
        unimplemented!("LevelHost::block_state_default")
    }
    /// The full block state name and properties, as `BlockStateParser.serialize`; None for an unknown id.
    fn state_string(&self, _state: BlockState) -> Option<String> {
        unimplemented!("LevelHost::state_string")
    }
    /// Lowest build Y (`LevelHeightAccessor.getMinY`).
    fn min_y(&self) -> i32 {
        unimplemented!("LevelHost::min_y")
    }
    /// Build height (`LevelHeightAccessor.getHeight`).
    fn height(&self) -> i32 {
        unimplemented!("LevelHost::height")
    }
    /// `BlockState.is(TagKey)`: numeric membership of the resolved block in the merged block tag.
    /// Unknown tags return false; unavailable authoritative tags or block mappings return None.
    fn block_in_tag(&self, _block: BlockKey, _tag: &str) -> Option<bool> {
        unimplemented!("LevelHost::block_in_tag")
    }
    /// The merged-tag service for this level's owning-thread context.
    /// Views without tag tables answer `Unavailable` for typed lookups and `None` otherwise.
    fn tags(&self) -> &dyn Tags {
        &crate::world::tags::NoTags
    }
    /// Facts about block states, as the game's tables hold them (`host.block_states()`).
    /// Views without game tables answer `None` or [`BlockStateError::Unavailable`].
    fn block_states(&self) -> BlockStates<'_> {
        BlockStates::unavailable()
    }
    /// `BlockGetter.getFluidState`: the fluid at `pos`, the empty fluid where there is none.
    /// None where the position is not loaded or outside the build height; it never loads a chunk.
    fn fluid_state(&self, _pos: [i32; 3]) -> Option<FluidState> {
        unimplemented!("LevelHost::fluid_state")
    }
    /// `BlockState.getFluidState`: the fluid a state holds (water for a waterlogged one). None
    /// for an id no state has.
    fn state_fluid_state(&self, _state: BlockState) -> Option<FluidState> {
        unimplemented!("LevelHost::state_fluid_state")
    }
    /// `FluidState.is(TagKey)`: whether the fluid registry name is in the merged fluid tag, as `block_in_tag` reads.
    fn fluid_in_tag(&self, _fluid: &str, _tag: &str) -> Option<bool> {
        unimplemented!("LevelHost::fluid_in_tag")
    }
    /// `BlockState.setValue`, through `native_state_with_property`; None if invalid.
    fn state_with_property(
        &self,
        _state: BlockState,
        _key: &str,
        _value: &str,
    ) -> Option<BlockState> {
        unimplemented!("LevelHost::state_with_property")
    }
    /// The stored light of one layer at `pos` (`BlockAndLightGetter.getBrightness`), 0 to 15.
    /// It reads the game's own light query: above the build height the sky is 15 and below it 0,
    /// and a chunk that isn't loaded reads as full sky and no block light. It never loads a chunk.
    fn brightness(&self, _layer: LightLayer, _pos: [i32; 3]) -> i32 {
        unimplemented!("LevelHost::brightness")
    }
    /// `BlockAndLightGetter.getRawBrightness(pos, darkening)`: the brighter of the block light
    /// and the sky light less `sky_darken`. `CropBlock.randomTick` asks it with 0.
    fn raw_brightness(&self, _pos: [i32; 3], _sky_darken: i32) -> i32 {
        unimplemented!("LevelHost::raw_brightness")
    }
    /// `Level.isLoaded`: `pos` is inside the build height and its chunk is loaded. Asking never
    /// loads the chunk.
    fn is_loaded(&self, _pos: [i32; 3]) -> bool {
        unimplemented!("LevelHost::is_loaded")
    }
    /// `Level.isRainingAt`: it rains in this level and `pos` is open to the sky (full sky light,
    /// nothing motion-blocking or fluid above it) in a biome whose precipitation there is rain,
    /// not snow or none. False where `pos` is not loaded, the chunk is never loaded for it.
    fn is_raining_at(&self, _pos: [i32; 3]) -> bool {
        unimplemented!("LevelHost::is_raining_at")
    }
    /// `LevelReader.enabledFeatures`: the feature flags the world enables.
    fn enabled_features(&self) -> FeatureFlags {
        unimplemented!("LevelHost::enabled_features")
    }
    /// Whether the resident block at `pos` offers the item capability (`ITEMS`) on `side`,
    /// without constructing a handler, inspecting slots, opening loot, or loading chunks.
    /// `None` for `side` is an unsided query, not a search through faces.
    /// Returns `Some(true)` when a provider offers an item handler, `Some(false)` when the
    /// position is resident and none does, and `None` when the view cannot resolve the
    /// position (unloaded chunk, outside world bounds, or unavailable residency context).
    /// A mod's provider counts only if it was registered with `block_capability_offer` or
    /// `block_entity_capability_offer`. One registered without `_offer` needs the server host,
    /// so this doesn't ask it: `Some(false)` can be a block whose items `LevelRef::capability` finds.
    fn has_item_capability(&self, _pos: [i32; 3], _side: Option<Direction>) -> Option<bool> {
        None
    }
    /// How strongly the block at `pos` powers its neighbour on the `direction` side, power it
    /// conducts included (`SignalGetter.getSignal(pos, direction)`), 0 to 15: the game's own
    /// read, mods' `block_signal` and `should_check_weak_power` parts included, as
    /// `LevelRef::signal` reads it. Returns `None` where the callback's level has no signal view.
    fn try_signal(&self, _pos: [i32; 3], _direction: Direction) -> Option<i32> {
        None
    }
    /// The strong power alone that the block at `pos` gives that way
    /// (`SignalGetter.getDirectSignal(pos, direction)`), 0 to 15. Returns `None` where the
    /// callback's level has no signal view.
    fn try_direct_signal(&self, _pos: [i32; 3], _direction: Direction) -> Option<i32> {
        None
    }
    /// The strongest strong power reaching the block at `pos` (`SignalGetter.getDirectSignalTo`).
    /// Returns `None` where the callback's level has no signal view.
    fn try_direct_signal_to(&self, _pos: [i32; 3]) -> Option<i32> {
        None
    }
    /// The strongest power reaching the block at `pos` (`SignalGetter.getBestNeighborSignal`).
    /// Returns `None` where the callback's level has no signal view.
    fn try_best_neighbor_signal(&self, _pos: [i32; 3]) -> Option<i32> {
        None
    }
    /// Whether any neighbour powers the block at `pos` (`SignalGetter.hasNeighborSignal`),
    /// asking no side past the first that does. Returns `None` where the callback's level has no
    /// signal view.
    fn try_has_neighbor_signal(&self, _pos: [i32; 3]) -> Option<bool> {
        None
    }
    /// The block's collision boxes at `pos`, block-local (`[min_x, min_y, min_z, max_x, max_y,
    /// max_z]`), with an empty collision context. Empty for a block with no collision; `None` for
    /// an unloaded position, outside the build height, or where the callback's level has no
    /// collision view. Never loads a chunk.
    fn collision_shape(&self, _pos: [i32; 3]) -> Option<Vec<[f64; 6]>> {
        None
    }
    /// Whether `pos` sees the sky (`BlockAndLightGetter.canSeeSky`): the published sky light
    /// is full (15). `Some(false)` in dimensions without a sky layer; in skylit dimensions
    /// storage gives full sky above the allocated column and where no column is resident.
    /// Does not load chunks. `None` for unavailable views.
    fn can_see_sky(&self, _pos: [i32; 3]) -> Option<bool> {
        None
    }
}
