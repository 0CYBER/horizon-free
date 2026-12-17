//! Immutable block metadata and registry facts (`host.block_states()`).
//! Queries consume owned API block states, never world numeric IDs. Both sides read the
//! game's published tables; definitions are copied out and property values are borrowed.
use crate::{
    BackendRef, BlockKey, BlockMetadata, BlockSoundType, BlockState, BlockStateError,
    BlockStateRange, BlockStateRecord, FluidDefinition, FluidKey, FluidState, FluidStateError,
    FluidTypeProperties, Host, PathType, PushReaction,
};

/// Static empty-context collision shape of a block state
/// (`BlockState.getCollisionShape(level, pos, CollisionContext.empty())`), in block-local
/// coordinates `[min_x, min_y, min_z, max_x, max_y, max_z]`.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub enum StateCollision {
    /// The state has the same collision boxes in every position and collision context
    /// (stone, air, fences, slabs).
    Fixed(Vec<[f64; 6]>),
    /// The boxes are the empty-context collision shape, while an entity or placement context
    /// may see a different shape (scaffolding, powder snow, water, lava, or a block with
    /// per-entity-kind collision shapes).
    Contextual(Vec<[f64; 6]>),
    /// The collision shape depends on the block's position or block entity and cannot be
    /// answered from the state alone (bamboo, pointed dripstone, shulker boxes, moving pistons).
    Positional,
}

/// Static landing properties declared by a block (`BlockBehaviour.Properties`):
/// `bounceRestitution` and `fallDistanceReduction` only, without block-class `fallOn` overrides
/// such as hay bales, honey blocks or slime blocks.
#[derive(Clone, Copy, Debug, PartialEq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub struct BlockLanding {
    /// `BlockBehaviour.Properties.bounceRestitution`: vertical speed fraction preserved on bounce
    /// (slime block 1.0, bed and shelf mushroom 0.75, most blocks 0.0).
    pub bounce_restitution: f32,
    /// `BlockBehaviour.Properties.fallDistanceReduction`: fraction subtracted from fall distance
    /// on landing (bed and shelf mushroom 0.5, most blocks 0.0).
    pub fall_distance_reduction: f32,
}

impl BlockLanding {
    /// Construct a static landing-property record.
    pub const fn new(bounce_restitution: f32, fall_distance_reduction: f32) -> Self {
        Self {
            bounce_restitution,
            fall_distance_reduction,
        }
    }
}

/// One property and its legal values in a state definition.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub struct StateProperty {
    /// Property name.
    pub name: String,
    /// Legal serialized values.
    pub values: Vec<String>,
}

impl StateProperty {
    /// Construct a definition entry from a property name and legal values.
    pub fn new(name: String, values: Vec<String>) -> Self {
        Self { name, values }
    }
}

/// A property constraint used when matching a state.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub struct StateConstraint {
    /// Property name.
    pub name: String,
    /// Required serialized value.
    pub value: String,
}

impl StateConstraint {
    /// Construct a property constraint.
    pub fn new(name: impl Into<String>, value: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            value: value.into(),
        }
    }
}

/// An invalid constraint, identifying its index in the supplied list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub enum StateMatchError {
    /// The definition has no such property.
    UnknownProperty(u32),
    /// The property does not admit this value.
    InvalidValue(u32),
}

/// Fallback backend for hosts and level views without game tables: every read answers
/// `None`, `BlockStateError::Unavailable`, or `FluidStateError::NoWorldState` without panicking.
struct NoBlockTables;

impl crate::prelude::BlockStatesBackend for NoBlockTables {
    fn block_metadata_name(&self, _block: BlockKey) -> Result<&str, BlockStateError> {
        Err(BlockStateError::Unavailable)
    }
    fn block_metadata_property(
        &self,
        _state: BlockStateRecord,
        _name: &str,
    ) -> Result<Option<&str>, BlockStateError> {
        Err(BlockStateError::Unavailable)
    }
    fn block_metadata_visit_properties(
        &self,
        _state: BlockStateRecord,
        _visit: &mut dyn FnMut(&str, &str),
    ) -> Result<(), BlockStateError> {
        Err(BlockStateError::Unavailable)
    }
    fn block_metadata_with(
        &self,
        _state: BlockStateRecord,
        _name: &str,
        _value: &str,
    ) -> Result<BlockStateRecord, BlockStateError> {
        Err(BlockStateError::Unavailable)
    }
    fn block_metadata_of(
        &self,
        _block: BlockKey,
        _properties: &[StateConstraint],
    ) -> Result<BlockStateRecord, BlockStateError> {
        Err(BlockStateError::Unavailable)
    }
    fn block_state_replaceable(&self, _state: BlockState) -> Option<bool> {
        None
    }
    fn block_state_destroy_speed(&self, _state: BlockState) -> Option<f32> {
        None
    }
    fn block_state_explosion_resistance(&self, _state: BlockState) -> Option<f32> {
        None
    }
    fn block_state_sound(&self, _state: BlockState) -> Option<BlockSoundType> {
        None
    }
    fn block_state_has_block_entity(&self, _state: BlockState) -> Option<bool> {
        None
    }
    fn block_state_block_entity_type(&self, _state: BlockState) -> Option<String> {
        None
    }
    fn block_state_map_color(&self, _state: BlockState) -> Option<u8> {
        None
    }
    fn block_state_map_color_rgba(&self, _packed: u8) -> Option<[u8; 4]> {
        None
    }
    fn block_states_of(&self, _block: BlockKey) -> Option<BlockStateRange> {
        None
    }
    fn block_state_definition(&self, _block: BlockKey) -> Option<Vec<StateProperty>> {
        None
    }
    fn block_state_matches(
        &self,
        _state: BlockState,
        _block: BlockKey,
        _constraints: &[StateConstraint],
    ) -> Option<Result<bool, StateMatchError>> {
        None
    }
    fn fluid_state_definition(&self, _fluid: FluidKey) -> Option<FluidDefinition> {
        None
    }
    fn fluid_type_properties(&self, _fluid: FluidKey) -> Option<FluidTypeProperties> {
        None
    }
    fn fluid_legacy_block(&self, _state: FluidState) -> Option<crate::BlockStateId> {
        None
    }
    fn fluid_state_validate(
        &self,
        _fluid: FluidKey,
        _constraints: &[StateConstraint],
    ) -> Result<(), FluidStateError> {
        Err(FluidStateError::NoWorldState)
    }
    fn block_state_light_emission(&self, _state: BlockState) -> Option<u8> {
        None
    }
    fn block_state_friction(&self, _state: BlockState) -> Option<f32> {
        None
    }
    fn block_state_collision(&self, _state: BlockState) -> Option<StateCollision> {
        None
    }
    fn block_state_landing(&self, _state: BlockState) -> Option<BlockLanding> {
        None
    }
    fn block_state_path_type(&self, _state: BlockState) -> Option<PathType> {
        None
    }
    fn block_state_speed_factor(&self, _state: BlockState) -> Option<f32> {
        None
    }
    fn block_state_jump_factor(&self, _state: BlockState) -> Option<f32> {
        None
    }
    fn block_state_solid_render(&self, _state: BlockState) -> Option<bool> {
        None
    }
    fn block_state_propagates_skylight_down(&self, _state: BlockState) -> Option<bool> {
        None
    }
    fn block_state_is_air(&self, _state: BlockState) -> Option<bool> {
        None
    }
    fn block_state_is_bonemealable(&self, _state: BlockState) -> Option<bool> {
        None
    }
    fn block_state_is_fire(&self, _state: BlockState) -> Option<bool> {
        None
    }
    fn block_state_is_redstone_conductor(&self, _state: BlockState) -> Option<bool> {
        None
    }
    fn block_state_requires_correct_tool(&self, _state: BlockState) -> Option<bool> {
        None
    }
    fn block_state_correct_tool_for_drops(
        &self,
        _state: BlockState,
        _stack: &crate::ItemStack,
    ) -> Option<bool> {
        None
    }
    fn block_state_poi_type(&self, _state: BlockState) -> Option<crate::Identifier> {
        None
    }
    fn block_state_push_reaction(&self, _state: BlockState) -> Option<PushReaction> {
        None
    }
    fn block_state_enchant_power_bonus(&self, _state: BlockState) -> Option<f32> {
        None
    }
    fn block_state_rotated(
        &self,
        _state: BlockState,
        _pos: [i32; 3],
        _rotation: crate::StructureRotation,
    ) -> Option<BlockState> {
        None
    }
    fn block_state_mirrored(
        &self,
        _state: BlockState,
        _pos: [i32; 3],
        _mirror: crate::StructureMirror,
    ) -> Option<BlockState> {
        None
    }
    fn block_state_light_dampening(&self, _state: BlockState) -> Option<u8> {
        None
    }
    fn block_state_is_suffocating(&self, _state: BlockState) -> Option<bool> {
        None
    }
    fn block_state_is_valid_spawn(&self, _state: BlockState, _entity_type: &str) -> Option<bool> {
        None
    }
    fn block_state_block_class(&self, _state: BlockState, _class: BlockClass) -> Option<bool> {
        None
    }
}

/// A vanilla block class or interface a block can belong to (`block instanceof ...`), read
/// through [`BlockStates::block_class`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub enum BlockClass {
    /// `net.minecraft.world.level.block.Fallable`: blocks that can turn into a falling block
    /// entity — every `FallingBlock` (sand, red sand, gravel, concrete powders, anvils, dragon
    /// egg), `BrushableBlock` (suspicious sand and gravel), `PointedDripstoneBlock` (pointed
    /// dripstone, speleothem, sulfur spikes), and mod blocks inheriting from their templates.
    Fallable,
}

// no wire: borrowed host or registrar backend; access stays scoped to the owning call.
/// The block-state facts service: `host.block_states()` or `level.block_states()`.
// exhaustive: its field is private; only `host.block_states()` and `level.block_states()` build one
pub struct BlockStates<'a> {
    backend: &'a dyn crate::prelude::BlockStatesBackend,
}

impl<'a> BlockStates<'a> {
    /// Construct a `BlockStates` service over `backend`.
    // hidden: game-side and wire constructor; mods get a `BlockStates` from a host or level view
    #[doc(hidden)]
    pub fn of(backend: &'a dyn crate::prelude::BlockStatesBackend) -> Self {
        Self { backend }
    }

    /// A `BlockStates` service with no tables behind it: every read answers `None` or
    /// `BlockStateError::Unavailable`.
    // hidden: default for hosts and level views without game tables
    #[doc(hidden)]
    pub fn unavailable() -> Self {
        Self {
            backend: &NoBlockTables,
        }
    }

    /// The backend behind this service, for wire frame lending.
    // hidden: wire host dispatch reads through this
    #[doc(hidden)]
    pub fn backend(self) -> &'a dyn crate::prelude::BlockStatesBackend {
        self.backend
    }
}

/// Reaches [`BlockStates`] from any host.
pub trait HostBlockStates {
    /// Facts about block states, as the game's tables hold them.
    fn block_states(&self) -> BlockStates<'_>;
}

impl<H: Host + ?Sized> HostBlockStates for H {
    fn block_states(&self) -> BlockStates<'_> {
        match self.backend() {
            Some(backend) => BlockStates::of(BackendRef::open(backend)),
            None => BlockStates::unavailable(),
        }
    }
}

impl BlockMetadata for BlockStates<'_> {
    fn name(&self, block: BlockKey) -> Result<&str, BlockStateError> {
        self.backend.block_metadata_name(block)
    }
    fn property(
        &self,
        state: BlockStateRecord,
        name: &str,
    ) -> Result<Option<&str>, BlockStateError> {
        self.backend.block_metadata_property(state, name)
    }
    fn visit_properties(
        &self,
        state: BlockStateRecord,
        visit: &mut dyn FnMut(&str, &str),
    ) -> Result<(), BlockStateError> {
        self.backend.block_metadata_visit_properties(state, visit)
    }
    fn with(
        &self,
        state: BlockStateRecord,
        name: &str,
        value: &str,
    ) -> Result<BlockStateRecord, BlockStateError> {
        self.backend.block_metadata_with(state, name, value)
    }
    fn of(
        &self,
        block: BlockKey,
        properties: &[StateConstraint],
    ) -> Result<BlockStateRecord, BlockStateError> {
        self.backend.block_metadata_of(block, properties)
    }
}

impl BlockStates<'_> {
    /// `state` turned by `rotation` about the vertical axis, as a structure template turns each
    /// state it places at `pos` (`BlockState.rotate`): facings and axes turn, stair and rail
    /// shapes and a sign's 16-step `rotation` remap, fences and walls swap their sides. A mod
    /// block whose parts answer the `rotate` hook is asked; any other turns as the vanilla block
    /// it was declared from does. None for an unknown state, or a host without a game.
    pub fn rotated(
        &self,
        state: BlockState,
        pos: [i32; 3],
        rotation: crate::StructureRotation,
    ) -> Option<BlockState> {
        self.backend.block_state_rotated(state, pos, rotation)
    }
    /// `state` mirrored by `mirror`, as a structure template mirrors each state it places
    /// at `pos` (`BlockState.mirror`): the game's blocks swap their facings, shapes and sides. A
    /// mod block whose parts answer the `mirror` hook is asked; any other mirrors as the vanilla
    /// block it was declared from does. None as for `rotated`.
    pub fn mirrored(
        &self,
        state: BlockState,
        pos: [i32; 3],
        mirror: crate::StructureMirror,
    ) -> Option<BlockState> {
        self.backend.block_state_mirrored(state, pos, mirror)
    }
    /// `BlockState.canBeReplaced()`: whether placing a block where `state` stands replaces it
    /// (air, grass, water, snow layers). None for an unknown state, or a host without a game.
    pub fn replaceable(&self, state: BlockState) -> Option<bool> {
        self.backend.block_state_replaceable(state)
    }
    /// How hard `state` is to break (`BlockBehaviour.Properties.destroyTime`, as
    /// `BlockState.getDestroySpeed` reads it): stone 1.5, obsidian 50, -1 for a block that
    /// can't be broken. None as for `replaceable`.
    pub fn destroy_speed(&self, state: BlockState) -> Option<f32> {
        self.backend.block_state_destroy_speed(state)
    }
    /// The explosion resistance `state`'s block declares (`Block.getExplosionResistance`): stone
    /// 6, obsidian 1200, bedrock 3,600,000. What a blast meets at a position, parts and fluids
    /// included, is [`LevelRef::explosion_resistance`](crate::LevelRef::explosion_resistance).
    /// None as for `replaceable`.
    pub fn explosion_resistance(&self, state: BlockState) -> Option<f32> {
        self.backend.block_state_explosion_resistance(state)
    }
    /// `state`'s sounds (`BlockState.getSoundType()`). None as for `replaceable`.
    pub fn sound(&self, state: BlockState) -> Option<BlockSoundType> {
        self.backend.block_state_sound(state)
    }
    /// `BlockState.hasBlockEntity()`. None as for `replaceable`.
    pub fn has_block_entity(&self, state: BlockState) -> Option<bool> {
        self.backend.block_state_has_block_entity(state)
    }
    /// The block entity type id a block of this state carries (`minecraft:chest`, or the type a
    /// mod declared for its block). None for an unknown state and for a state with no block
    /// entity, as for `has_block_entity`.
    pub fn block_entity_type(&self, state: BlockState) -> Option<String> {
        self.backend.block_state_block_entity_type(state)
    }
    /// `BlockState.getMapColor`: the state's `MapColor.id`, 0 for none (`MapColor.NONE`).
    /// None as for `replaceable`.
    pub fn map_color(&self, state: BlockState) -> Option<u8> {
        self.backend.block_state_map_color(state)
    }
    /// `MapColor.getColorFromPackedId`: decode a packed map pixel (upper 6 bits palette ID,
    /// lower 2 bits shade) to shaded RGBA bytes, matching vanilla map rendering. Palette ID 0
    /// (`MapColor.NONE`) and undefined IDs decode to `[0, 0, 0, 0]`. None for a host without
    /// a game.
    pub fn map_color_rgba(&self, packed: u8) -> Option<[u8; 4]> {
        self.backend.block_state_map_color_rgba(packed)
    }
    /// The block's property names and legal serialized values. None without resolved tables.
    pub fn definition(&self, block: crate::BlockKey) -> Option<Vec<StateProperty>> {
        self.backend.block_state_definition(block)
    }

    /// Match a state against a block and partial property constraints. Unknown properties and
    /// values are errors even when the state belongs to a different block. None means the
    /// owning thread has no resolved tables or the state is unknown.
    pub fn matches(
        &self,
        state: BlockState,
        block: crate::BlockKey,
        constraints: &[StateConstraint],
    ) -> Option<Result<bool, StateMatchError>> {
        self.backend.block_state_matches(state, block, constraints)
    }

    /// The states of `block` (`minecraft:oak_stairs`), `StateDefinition.getPossibleStates`.
    /// Local ordinals retain their meaning if world numeric IDs reorder on reload.
    /// None before metadata is published, for an unknown block or for a host without a game.
    pub fn states_of(&self, block: crate::BlockKey) -> Option<BlockStateRange> {
        self.backend.block_states_of(block)
    }

    /// `BlockState.getLightEmission()`: the light `state` gives off, 0 to 15 (glowstone 15).
    /// A block declaring `dynamic_light` may emit another level at a position through its
    /// parts' `light_emission`; this is the state's own. None as for `replaceable`.
    pub fn light_emission(&self, state: BlockState) -> Option<u8> {
        self.backend.block_state_light_emission(state)
    }
    /// `Block.getFriction()`: how slippery `state`'s block is, 0.6 for most, ice 0.98.
    /// None as for `replaceable`.
    pub fn friction(&self, state: BlockState) -> Option<f32> {
        self.backend.block_state_friction(state)
    }
    /// `BlockState.getCollisionShape(level, pos, CollisionContext.empty())` classified by
    /// whether the state's collision shape is fixed, varies with entity/placement context, or
    /// depends on position/block entity. None as for `replaceable`.
    pub fn collision(&self, state: BlockState) -> Option<StateCollision> {
        self.backend.block_state_collision(state)
    }
    /// Static landing properties from `BlockBehaviour.Properties` (`bounceRestitution` and
    /// `fallDistanceReduction` only, without block-class `fallOn` overrides). None as for
    /// `replaceable`.
    pub fn landing(&self, state: BlockState) -> Option<BlockLanding> {
        self.backend.block_state_landing(state)
    }
    /// `WalkNodeEvaluator.getPathTypeFromState`: the state's static pathfinding node type
    /// (after state-only `isPathfindable` parts, without per-position hooks or neighbour rules).
    /// None until world resources finish loading, for an unknown state, or on a host without a
    /// game.
    pub fn path_type(&self, state: BlockState) -> Option<PathType> {
        self.backend.block_state_path_type(state)
    }
    /// `Block.getSpeedFactor()`: the horizontal movement multiplier of `state`'s block
    /// (1.0 for most, 0.4 for soul sand and honey). Reads the block's declared movement
    /// table without asking `block_speed_factor` parts. None as for `replaceable`.
    pub fn speed_factor(&self, state: BlockState) -> Option<f32> {
        self.backend.block_state_speed_factor(state)
    }
    /// `Block.getJumpFactor()`: the jump impulse multiplier of `state`'s block (1.0 for
    /// most, 0.5 for honey). Reads the block's declared movement table without asking
    /// `block_jump_factor` parts. None as for `replaceable`.
    pub fn jump_factor(&self, state: BlockState) -> Option<f32> {
        self.backend.block_state_jump_factor(state)
    }
    /// `BlockState.isSolidRender()`: an opaque full cube that hides the faces beside it (stone
    /// yes, glass no). None as for `replaceable`.
    pub fn is_solid_render(&self, state: BlockState) -> Option<bool> {
        self.backend.block_state_solid_render(state)
    }
    /// `BlockState.propagatesSkylightDown()`: whether skylight passes straight through `state`
    /// without attenuating (air and glass yes, stone no). None as for `replaceable`.
    pub fn propagates_skylight_down(&self, state: BlockState) -> Option<bool> {
        self.backend.block_state_propagates_skylight_down(state)
    }
    /// `BlockState.isAir()`: the engine's exported per-state air flag (air and cave air yes,
    /// stone and short grass no), not the `#minecraft:air` tag a data pack may change. None as
    /// for `replaceable`.
    pub fn is_air(&self, state: BlockState) -> Option<bool> {
        self.backend.block_state_is_air(state)
    }
    /// `instanceof BonemealableBlock`: whether `state`'s block implements vanilla's
    /// `BonemealableBlock` interface (wheat, oak saplings and grass blocks yes, stone no). None
    /// as for `replaceable`.
    pub fn is_bonemealable(&self, state: BlockState) -> Option<bool> {
        self.backend.block_state_is_bonemealable(state)
    }
    /// `BlockTags.FIRE`: `state`'s block is `minecraft:fire` or `minecraft:soul_fire`. None as for
    /// `replaceable`.
    pub fn is_fire(&self, state: BlockState) -> Option<bool> {
        self.backend.block_state_is_fire(state)
    }
    /// `BlockState.isRedstoneConductor` for `state` alone (without a level position): stone yes,
    /// glass and air no. Positional overrides (such as an open shulker box) need
    /// [`LevelRef::is_redstone_conductor`](crate::LevelRef::is_redstone_conductor). None as for
    /// `replaceable`.
    pub fn is_redstone_conductor(&self, state: BlockState) -> Option<bool> {
        self.backend.block_state_is_redstone_conductor(state)
    }
    /// `BlockState.requiresCorrectToolForDrops()`: `state` drops its loot only when mined with a
    /// correct tool (obsidian yes, dirt no). None as for `replaceable`.
    pub fn requires_correct_tool(&self, state: BlockState) -> Option<bool> {
        self.backend.block_state_requires_correct_tool(state)
    }
    /// `ItemStack.isCorrectToolForDrops(state)`: whether `stack` is a correct tool for `state`'s
    /// drops (a wooden pickaxe for stone, not for obsidian); false for an empty stack or an
    /// item that is no tool. Whether a block needs one at all is
    /// [`requires_correct_tool`](Self::requires_correct_tool); a player's whole answer is
    /// [`PlayerRef::has_correct_tool_for_drops`](crate::PlayerRef::has_correct_tool_for_drops).
    /// None as for `replaceable`.
    pub fn is_correct_tool_for_drops(
        &self,
        state: BlockState,
        stack: &crate::ItemStack,
    ) -> Option<bool> {
        self.backend
            .block_state_correct_tool_for_drops(state, stack)
    }
    /// `BlockState.getLightDampening()`: how many light levels `state` stops, 0 to 15 (stone 15,
    /// water and leaves 1, glass and air 0). None as for `replaceable`.
    pub fn light_dampening(&self, state: BlockState) -> Option<u8> {
        self.backend.block_state_light_dampening(state)
    }
    /// `BlockState.isSuffocating` for `state` alone (without a level position): stone and mud
    /// yes, glass, leaves, moving pistons and extended pistons no, retracted pistons yes. None
    /// when the answer needs a position or a block entity (a shulker box or a dynamic collision
    /// shape; ask [`LevelRef::state_is_suffocating`](crate::LevelRef::state_is_suffocating)),
    /// and as for `replaceable`.
    pub fn is_suffocating(&self, state: BlockState) -> Option<bool> {
        self.backend.block_state_is_suffocating(state)
    }
    /// `BlockState.isValidSpawn` for `state` and `entity_type` (`minecraft:zombie`,
    /// `minecraft:parrot`, `minecraft:polar_bear`): whether a mob of that type may spawn on top
    /// of `state`. None for an entity type with no spawn species, and as for `replaceable`.
    pub fn is_valid_spawn(&self, state: BlockState, entity_type: &str) -> Option<bool> {
        self.backend.block_state_is_valid_spawn(state, entity_type)
    }
    /// Whether `state`'s block belongs to `class` (`block instanceof ...`), read from the game's
    /// exported block-behaviour tables (including mod blocks inheriting a vanilla template).
    /// None as for `replaceable`.
    pub fn block_class(&self, state: BlockState, class: BlockClass) -> Option<bool> {
        self.backend.block_state_block_class(state, class)
    }
    /// `PoiTypes.forState(state)`: the point-of-interest type identifier `state` belongs to
    /// (`minecraft:home` for a bed head, `minecraft:meeting` for a bell, `minecraft:librarian`
    /// for a lectern), including states mods added via `extend_poi_types`. None for a state
    /// in no POI type, for an unknown state, or on a host without a game.
    pub fn poi_type(&self, state: BlockState) -> Option<crate::Identifier> {
        self.backend.block_state_poi_type(state)
    }
    /// `BlockState.getPistonPushReaction()`: how a piston treats `state`, read from the
    /// already-resolved per-state reaction cache without loading chunks or running providers
    /// again. None as for `replaceable`, or while a `piston_push_reaction` provider is active.
    pub fn push_reaction(&self, state: BlockState) -> Option<PushReaction> {
        self.backend.block_state_push_reaction(state)
    }
    /// `IBlockExtension.getEnchantPowerBonus` for `state` alone (with the fixed origin position),
    /// keeping a provider's non-finite answer unchanged. None as for `replaceable`, or while an
    /// `enchant_power_bonus` provider is active.
    pub fn enchant_power_bonus(&self, state: BlockState) -> Option<f32> {
        self.backend.block_state_enchant_power_bonus(state)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A mod's test double: a host with no game behind it.
    struct Double;
    impl Host for Double {}
    mod_api::impl_host_areas!(Double);

    #[test]
    fn a_host_without_a_game_answers_none() {
        let facts = Double.block_states();
        let state: BlockState = BlockStateRecord::new(crate::BlockKey(0), 0).into();
        assert_eq!(facts.replaceable(state), None);
        assert_eq!(facts.destroy_speed(state), None);
        assert_eq!(facts.sound(state), None);
        assert_eq!(facts.has_block_entity(state), None);
        assert_eq!(facts.map_color(state), None);
        assert_eq!(facts.map_color_rgba(4), None);
        assert_eq!(facts.states_of(crate::BlockKey(0)), None);
        assert_eq!(facts.light_emission(state), None);
        assert_eq!(facts.friction(state), None);
        assert_eq!(facts.collision(state), None);
        assert_eq!(facts.landing(state), None);
        assert_eq!(facts.path_type(state), None);
        assert_eq!(facts.speed_factor(state), None);
        assert_eq!(facts.jump_factor(state), None);
        assert_eq!(facts.is_solid_render(state), None);
        assert_eq!(facts.propagates_skylight_down(state), None);
        assert_eq!(facts.is_air(state), None);
        assert_eq!(facts.is_bonemealable(state), None);
        assert_eq!(facts.is_fire(state), None);
        assert_eq!(facts.is_redstone_conductor(state), None);
        assert_eq!(facts.requires_correct_tool(state), None);
        let stack = crate::ItemStack::of(crate::ItemKey(0));
        assert_eq!(facts.is_correct_tool_for_drops(state, &stack), None);
        assert_eq!(facts.light_dampening(state), None);
        assert_eq!(facts.is_suffocating(state), None);
        assert_eq!(facts.is_valid_spawn(state, "minecraft:zombie"), None);
        assert_eq!(facts.block_class(state, BlockClass::Fallable), None);
        assert_eq!(facts.poi_type(state), None);
        assert_eq!(facts.push_reaction(state), None);
        assert_eq!(facts.enchant_power_bonus(state), None);
    }

    #[test]
    fn a_level_host_without_tables_answers_unavailable_without_panicking() {
        use crate::LevelHost;

        struct BareLevel;
        impl LevelHost for BareLevel {}

        let level = BareLevel;
        let state: BlockState = BlockStateRecord::new(crate::BlockKey(0), 0).into();
        let facts = level.block_states();
        assert_eq!(facts.destroy_speed(state), None);
        assert_eq!(facts.collision(state), None);
        assert_eq!(facts.landing(state), None);
        assert_eq!(facts.path_type(state), None);
        assert_eq!(facts.poi_type(state), None);
        assert_eq!(facts.is_fire(state), None);
        assert_eq!(
            facts.name(crate::BlockKey(0)),
            Err(BlockStateError::Unavailable)
        );
        let tag_id = crate::Identifier::parse("minecraft:logs").unwrap();
        assert_eq!(level.tags().key(&tag_id), None);
        assert_eq!(level.tags().item_tag_names(), None);
        assert_eq!(level.tags().block_tag_names(), None);
        assert_eq!(level.tags().fluid_tag_names(), None);
    }
}
