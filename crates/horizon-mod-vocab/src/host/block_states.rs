//! Host method declarations; access defaults and game forwarders are generated.
#![allow(unused_variables)]
use crate::*;
/// The host's methods both sides share of the `block_states` area, implemented by the game and reached through [`Host`].
#[horizon_mod_api_macros::host_area]
pub trait BlockStatesHost {
    /// Side: both.
    /// Read a loaded, light-emitting block. No implicit chunk loading.
    #[access(WorldOnly)]
    fn lit_block_name(&self, pos: [i32; 3]) -> Option<BlockKey>;
    /// Side: both.
    /// Resolve a registered fluid identifier.
    #[access(WorldOnly)]
    fn fluid_key(&self, id: &str) -> Option<FluidKey>;
    /// Side: both.
    /// The state `name` names, read as `/setblock` reads a block
    /// (`BlockStateParser.parseForBlock`): `minecraft:oak_stairs[facing=east]`,
    /// `stone` for `minecraft:stone`, the properties left out at their
    /// default. Returns an owned block key and canonical local ordinal, never
    /// vanilla's numeric `Block.getId`. None for an unknown block,
    /// a property it doesn't have or a value it can't take, or block NBT
    /// (`{...}`); and, as `/setblock`'s argument, for anything after the
    /// block.
    #[access(Metadata)]
    fn block_state_id(&self, name: &str) -> Option<BlockState>;
    /// Side: both.
    /// The state `state` as `/setblock` takes it back
    /// (`BlockStateParser.serialize`): its block, then each property in
    /// name order, `minecraft:oak_stairs[facing=east,half=bottom,...]`, or
    /// the block alone for one with no properties. None for an unknown key
    /// or local ordinal; an invalid value never falls back to air.
    #[access(Metadata)]
    fn block_state_string(&self, state: BlockState) -> Option<String>;
    /// Side: both.
    /// The NBT a block state is saved as (`NbtUtils.writeBlockState`): `Name`, the
    /// block's id, and `Properties`, each property's serialized value, for a state with
    /// properties (air has none). This is the shape a structure or schematic file stores
    /// and the one `upgrade_block_state_nbt` takes. None for an unknown key or local
    /// ordinal.
    #[access(Metadata)]
    fn block_state_nbt(&self, state: BlockState) -> Option<Compound>;
    /// Side: both.
    /// The state saved block state NBT names (`NbtUtils.readBlockState`): `Name` with
    /// `Properties`, as `block_state_nbt` writes them, or the modern `id` with
    /// `properties` a chunk's palette holds. Read tolerantly, as vanilla's reader is: a
    /// missing property keeps its default, an unknown property is ignored, and a value the
    /// block does not accept keeps that property's default. None without a block name, or
    /// for a block this build does not know. A bare block name (a string palette entry) is
    /// [`block_state_id`](Self::block_state_id)'s.
    #[access(Metadata)]
    fn block_state_from_nbt(&self, nbt: &Compound) -> Option<BlockState>;
    /// Side: both.
    /// The default state of the resolved `block` key:
    /// `Block.defaultBlockState`, the one a block takes when nothing else
    /// says. None for an unknown block.
    #[access(Metadata)]
    fn block_state_default(&self, block: BlockKey) -> Option<BlockState>;
    /// Side: both.
    /// `Item.getCraftingRemainder`: Horizon currently stores the remainder's
    /// item id, so the result is a single plain stack.
    #[access(Metadata)]
    fn item_crafting_remainder(&self, stack: &ItemStack) -> Option<ItemStack>;
    /// Side: both.
    /// `Block.asItem`: the block's item identity, including air for a block with
    /// no item; None if either resolved identity is unavailable.
    #[access(Metadata)]
    fn block_item(&self, block: BlockKey) -> Option<ItemKey>;
    /// Side: both.
    /// The block `item` places (`BlockItem.getBlock`, as `Block.byItem` reads
    /// it): `minecraft:wheat_seeds` places `minecraft:wheat`, and a
    /// standing/wall item places its standing block, not the wall variant.
    /// None for an item that places no block, and for an unknown item.
    #[access(Metadata)]
    fn item_block(&self, item: ItemKey) -> Option<BlockKey>;
}
/// The server host's methods of the `block_states` area, implemented by the game and reached through [`ServerHost`].
#[horizon_mod_api_macros::host_area]
pub trait BlockStatesServerHost {
    /// Side: server.
    /// Sets property `key` of the block at `pos` to `value`, as a furnace's
    /// tick sets its `lit` (`Level.setBlock` with `UPDATE_ALL`: neighbours
    /// and clients are told); true when the block changed, false when the
    /// block has no such property or value, or the property already has
    /// `value` (as `Level.setBlock` for an unchanged state). The block
    /// entity stays.
    #[access(WorldOnly)]
    fn set_block_property(&mut self, pos: [i32; 3], key: &str, value: &str) -> bool;
    /// Side: server.
    /// `native_set_block_property` with `Level.setBlock`'s `flags`, as a
    /// brewing stand's tick sets its bottles with `flags::UPDATE_CLIENTS`.
    /// Players get the write when `UPDATE_CLIENTS` is set; false when this
    /// window isn't a server, and in each case `native_set_block_property`
    /// returns false.
    #[access(WorldOnly)]
    fn set_block_property_with(
        &mut self,
        pos: [i32; 3],
        key: &str,
        value: &str,
        flags: i32,
    ) -> bool;
}
/// The handles' reads of the `block_states` area, implemented by the game and reached through [`Backend`].
// hidden: a handle's backend, reached through `Backend`; mods call the handle, never this trait
#[doc(hidden)]
#[horizon_mod_api_macros::host_area]
pub trait BlockStatesBackend {
    /// Side: both.
    /// Borrow the canonical block name through the block metadata resource.
    #[access(Metadata)]
    fn block_metadata_name(&self, block: BlockKey) -> Result<&str, BlockStateError>;
    /// Side: both.
    /// Borrow a property's serialized value from the block metadata resource.
    #[access(Metadata)]
    fn block_metadata_property(
        &self,
        state: BlockStateRecord,
        name: &str,
    ) -> Result<Option<&str>, BlockStateError>;
    /// Side: both.
    /// Visit each property name and serialized value of a state in name order through the
    /// block metadata resource.
    #[access(Metadata)]
    fn block_metadata_visit_properties(
        &self,
        state: BlockStateRecord,
        visit: &mut dyn FnMut(&str, &str),
    ) -> Result<(), BlockStateError>;
    /// Side: both.
    /// Change a property through the block metadata resource.
    #[access(Metadata)]
    fn block_metadata_with(
        &self,
        state: BlockStateRecord,
        name: &str,
        value: &str,
    ) -> Result<BlockStateRecord, BlockStateError>;
    /// Side: both.
    /// Apply partial properties through the block metadata resource.
    #[access(Metadata)]
    fn block_metadata_of(
        &self,
        block: BlockKey,
        properties: &[StateConstraint],
    ) -> Result<BlockStateRecord, BlockStateError>;
    /// Side: both.
    /// `BlockState.canBeReplaced()`: whether placing a block where this state stands
    /// replaces it (air, grass, water, snow layers). None for an unknown state.
    #[access(Metadata)]
    fn block_state_replaceable(&self, state: BlockState) -> Option<bool>;
    /// Side: both.
    /// `BlockBehaviour.Properties.destroyTime`, as `BlockState.getDestroySpeed` reads it:
    /// stone 1.5, obsidian 50, bedrock -1 (it can't be broken). None for an unknown state.
    #[access(Metadata)]
    fn block_state_destroy_speed(&self, state: BlockState) -> Option<f32>;
    /// Side: both.
    /// The explosion resistance the block of this state declares (`Block.getExplosionResistance`,
    /// `BlockBehaviour.Properties.explosionResistance`): stone 6, obsidian 1200, bedrock 3,600,000,
    /// water 100. Not what a blast meets at a position, which parts, fluids and the blast's own
    /// rules change (`LevelRef::explosion_resistance`). None for an unknown state. A Horizon
    /// addition: vanilla only reads it per position.
    #[access(Metadata)]
    fn block_state_explosion_resistance(&self, state: BlockState) -> Option<f32>;
    /// Side: both.
    /// `BlockState.getSoundType()`: its volume, pitch and the sound events for breaking,
    /// stepping on, placing, hitting and falling on it. None for an unknown state.
    #[access(Metadata)]
    fn block_state_sound(&self, state: BlockState) -> Option<BlockSoundType>;
    /// Side: both.
    /// `BlockState.hasBlockEntity()`. None for an unknown state.
    #[access(Metadata)]
    fn block_state_has_block_entity(&self, state: BlockState) -> Option<bool>;
    /// Side: both.
    /// The id of the block entity type a block of this state carries (`minecraft:chest`): the type
    /// its `newBlockEntity` makes, as the game picks it when the block is placed; for a mod's block,
    /// the type the mod declared for it (`r.block_entity_type(..).blocks(..)`). None for an
    /// unknown state and for a state with no block entity, as `has_block_entity` answers `false`.
    /// A Horizon addition: vanilla has no single call for it.
    #[access(Metadata)]
    fn block_state_block_entity_type(&self, state: BlockState) -> Option<String>;
    /// Side: both.
    /// `BlockState.getMapColor(level, pos)` for a state whose colour does not depend on where it
    /// stands: its `MapColor.id`, 0 (`MapColor.NONE`) for no colour. Map items colour a column
    /// by it (`MapItem.update`). None for an unknown state.
    #[access(Metadata)]
    fn block_state_map_color(&self, state: BlockState) -> Option<u8>;
    /// Side: both.
    /// `MapColor.getColorFromPackedId`: decode a packed map pixel (upper 6 bits palette ID,
    /// lower 2 bits shade) to shaded RGBA bytes, matching vanilla map texture rendering.
    /// Palette ID 0 (`MapColor.NONE`) and undefined IDs decode to `[0, 0, 0, 0]`.
    #[access(Metadata)]
    fn block_state_map_color_rgba(&self, packed: u8) -> Option<[u8; 4]>;
    /// Side: both.
    /// The states of `block` (`StateDefinition.getPossibleStates`) in immutable local ordinal
    /// order, independent of world numeric IDs. None for unavailable metadata or an unknown block.
    #[access(Metadata)]
    fn block_states_of(&self, block: BlockKey) -> Option<BlockStateRange>;
    /// Side: both.
    /// The properties of a resolved block, copied for the mod as plain data.
    #[access(Metadata)]
    fn block_state_definition(&self, block: BlockKey) -> Option<Vec<StateProperty>>;
    /// Side: both.
    /// `state` turned by `rotation` about the vertical axis, as a structure template turns each
    /// state it places at `pos` (`BlockState.rotate`; NeoForge's `IBlockExtension.rotate` with
    /// the position): each block answers for its own properties, so facings and axes turn, stair
    /// and rail shapes and a sign's or banner's 16-step `rotation` remap, and fences and walls
    /// swap their sides. A mod block whose parts answer the `rotate` hook is asked, with `pos`;
    /// any other mod block turns as the vanilla block it was declared from does (its states copy
    /// that template's rows), and keeps its state only where that row leaves it unchanged. None
    /// for an unknown state or a rotation this game doesn't know.
    #[access(Metadata)]
    fn block_state_rotated(
        &self,
        state: BlockState,
        pos: [i32; 3],
        rotation: StructureRotation,
    ) -> Option<BlockState>;
    /// Side: both.
    /// `state` mirrored by `mirror`, as a structure template mirrors each state it places
    /// at `pos` (`BlockState.mirror`): the game's own blocks swap their facings, shapes and
    /// sides; a mod block's `mirror` parts are asked, and a mod block without them mirrors as the
    /// vanilla block it was declared from does (its states copy that template's rows). None for
    /// an unknown state or a mirror this game doesn't know.
    #[access(Metadata)]
    fn block_state_mirrored(
        &self,
        state: BlockState,
        pos: [i32; 3],
        mirror: StructureMirror,
    ) -> Option<BlockState>;
    /// Side: both.
    /// Match against the existing command registry definitions without allocating on the call.
    #[access(Metadata)]
    fn block_state_matches(
        &self,
        state: BlockState,
        block: BlockKey,
        constraints: &[StateConstraint],
    ) -> Option<Result<bool, StateMatchError>>;
    /// Side: both.
    /// A registered fluid's world default and legal properties, or TankOnly.
    /// None means the owning host has no resolved registry.
    #[access(Metadata)]
    fn fluid_state_definition(&self, fluid: FluidKey) -> Option<FluidDefinition>;
    /// Side: both.
    /// A registered fluid's level-independent type properties.
    /// None means the owning host has no resolved registry or `fluid` isn't in it.
    #[access(Metadata)]
    fn fluid_type_properties(&self, fluid: FluidKey) -> Option<FluidTypeProperties>;
    /// Side: both.
    /// `FluidState.createLegacyBlock`: the block state that holds `state` in the world, a water or
    /// lava block of the matching level (source, flowing amount, falling), a mod's world fluid's
    /// block, or air for the empty fluid. None for a state no fluid can be in (a tank-only
    /// fluid, an amount above 8, a zero amount for anything but the empty fluid, or a source
    /// that isn't full) and without a resolved registry.
    #[access(Metadata)]
    fn fluid_legacy_block(&self, state: FluidState) -> Option<BlockStateId>;
    /// Side: both.
    /// Validate partial property constraints in input order with indexed errors.
    /// An unavailable or tank-only definition returns NoWorldState.
    #[access(Metadata)]
    fn fluid_state_validate(
        &self,
        fluid: FluidKey,
        constraints: &[StateConstraint],
    ) -> Result<(), FluidStateError>;
    /// Side: both.
    /// `BlockState.getLightEmission()`: the light the state gives off, 0 to 15 (glowstone 15,
    /// a torch 14). A block declaring `dynamic_light` may emit another level at a position
    /// through its parts' `light_emission`; this is the state's own. None for an unknown state.
    #[access(Metadata)]
    fn block_state_light_emission(&self, state: BlockState) -> Option<u8>;
    /// Side: both.
    /// `Block.getFriction()`: how slippery the block is, 0.6 for most, ice 0.98, blue ice
    /// 0.989, slime 0.8. None for an unknown state.
    #[access(Metadata)]
    fn block_state_friction(&self, state: BlockState) -> Option<f32>;
    /// Side: both.
    /// `BlockState.getCollisionShape(level, pos, CollisionContext.empty())` classified as
    /// fixed, contextual, or positional. None for an unknown state.
    #[access(Metadata)]
    fn block_state_collision(&self, state: BlockState) -> Option<StateCollision>;
    /// Side: both.
    /// Static landing properties from `BlockBehaviour.Properties` (`bounceRestitution` and
    /// `fallDistanceReduction` only, without block-class `fallOn` overrides). None for an
    /// unknown state.
    #[access(Metadata)]
    fn block_state_landing(&self, state: BlockState) -> Option<BlockLanding>;
    /// Side: both.
    /// `WalkNodeEvaluator.getPathTypeFromState`: the state's static pathfinding node type
    /// (after state-only `isPathfindable` parts, without per-position hooks or neighbour rules).
    /// None until world resources finish loading or for an unknown state.
    #[access(Metadata)]
    fn block_state_path_type(&self, state: BlockState) -> Option<PathType>;
    /// Side: both.
    /// `Block.getSpeedFactor()`: the horizontal movement multiplier of the state's block
    /// (1.0 for most, 0.4 for soul sand and honey). Reads the block's declared movement
    /// table without asking `block_speed_factor` parts. None for an unknown state.
    #[access(Metadata)]
    fn block_state_speed_factor(&self, state: BlockState) -> Option<f32>;
    /// Side: both.
    /// `Block.getJumpFactor()`: the jump impulse multiplier of the state's block (1.0 for
    /// most, 0.5 for honey). Reads the block's declared movement table without asking
    /// `block_jump_factor` parts. None for an unknown state.
    #[access(Metadata)]
    fn block_state_jump_factor(&self, state: BlockState) -> Option<f32>;
    /// Side: both.
    /// `BlockState.isSolidRender()`: an opaque full cube that hides the faces beside it (stone
    /// yes; glass, leaves and single slabs no). None for an unknown state.
    #[access(Metadata)]
    fn block_state_solid_render(&self, state: BlockState) -> Option<bool>;
    /// Side: both.
    /// `BlockState.propagatesSkylightDown()`: whether skylight passes straight through this state
    /// without attenuating (air, glass and leaves yes; stone no). Reads the engine's per-state
    /// skylight flag, including block-specific overrides. None for an unknown state.
    #[access(Metadata)]
    fn block_state_propagates_skylight_down(&self, state: BlockState) -> Option<bool>;
    /// Side: both.
    /// `BlockState.isAir()`: the engine's exported per-state air flag (`minecraft:air`,
    /// `minecraft:cave_air`, `minecraft:void_air`), not the `#minecraft:air` tag a data pack may
    /// change. None for an unknown state.
    #[access(Metadata)]
    fn block_state_is_air(&self, state: BlockState) -> Option<bool>;
    /// Side: both.
    /// `instanceof BonemealableBlock`: whether the state's block implements vanilla's
    /// `BonemealableBlock` interface (wheat, oak saplings, grass blocks and rooted dirt yes;
    /// stone and planks no). None for an unknown state.
    #[access(Metadata)]
    fn block_state_is_bonemealable(&self, state: BlockState) -> Option<bool>;
    /// Side: both.
    /// `BlockTags.FIRE`: the state's block is `minecraft:fire` or `minecraft:soul_fire`, the two
    /// fire blocks of vanilla's tag. Air and other blocks answer false. None for an unknown state.
    #[access(Metadata)]
    fn block_state_is_fire(&self, state: BlockState) -> Option<bool>;
    /// Side: both.
    /// `BlockState.isRedstoneConductor` for the state alone (without a level position): true for
    /// blocks whose state conducts redstone power (stone yes, glass and air no). Positional
    /// overrides such as open shulker boxes require [`LevelRef::is_redstone_conductor`]. None for
    /// an unknown state.
    #[access(Metadata)]
    fn block_state_is_redstone_conductor(&self, state: BlockState) -> Option<bool>;
    /// Side: both.
    /// `BlockState.requiresCorrectToolForDrops()`: the block drops its loot only when mined
    /// with a correct tool (stone and obsidian yes, dirt no). None for an unknown state.
    #[access(Metadata)]
    fn block_state_requires_correct_tool(&self, state: BlockState) -> Option<bool>;
    /// Side: both.
    /// `ItemStack.isCorrectToolForDrops(state)`: the `minecraft:tool` rules of `stack` (its
    /// component, else its item's) name the block as one it harvests. False for an empty stack
    /// and for an item that is no tool. None for an unknown state.
    #[access(Metadata)]
    fn block_state_correct_tool_for_drops(
        &self,
        state: BlockState,
        stack: &ItemStack,
    ) -> Option<bool>;
    /// Side: both.
    /// `BlockState.getLightDampening()`: how many light levels `state` stops, 0 to 15 (stone 15,
    /// water and leaves 1, glass and air 0). None for an unknown state.
    #[access(Metadata)]
    fn block_state_light_dampening(&self, state: BlockState) -> Option<u8>;
    /// Side: both.
    /// `BlockState.isSuffocating` for the state alone (without a level position): stone and mud
    /// yes, glass, leaves, moving pistons and extended pistons no, retracted pistons yes. Reads
    /// the level's suffocation rules (the world's `#minecraft:causes_suffocation` on the server).
    /// None for an unknown state and when the answer needs a position or a block entity (a
    /// shulker box or a dynamic collision shape); use [`LevelRef::state_is_suffocating`] there.
    #[access(Metadata)]
    fn block_state_is_suffocating(&self, state: BlockState) -> Option<bool>;
    /// Side: both.
    /// `BlockState.isValidSpawn` for `state` and `entity_type` (`minecraft:zombie`,
    /// `minecraft:parrot`, `minecraft:polar_bear`): whether a mob of that type may spawn on top
    /// of `state`. None for an unknown state or an entity type with no spawn species.
    #[access(Metadata)]
    fn block_state_is_valid_spawn(&self, state: BlockState, entity_type: &str) -> Option<bool>;
    /// Side: both.
    /// `BlockState.isSuffocating(level, pos)` for a supplied `state` at `pos`, which need not be
    /// the block stored there, so a camouflaged block can ask about the state it shows. Runs the
    /// level's suffocation rules over its block entities: a shulker box suffocates unless the
    /// shulker box block entity at `pos` is not closed (no block entity there counts as closed);
    /// a dynamic collision shape is tested at `pos`. Reads active and parked server levels and
    /// the client's current or viewed level, never loads chunks. On a viewed level, whose
    /// shulker animation state is not maintained, an answer that needs a position or block
    /// entity is None rather than a guessed closed box; constant answers still read. None for
    /// an unloaded or out-of-height position, a stale handle, an unknown state, or a collision
    /// query error.
    #[access(WorldOnly)]
    fn level_state_is_suffocating(
        &self,
        level: LevelRef,
        state: BlockState,
        pos: [i32; 3],
    ) -> Option<bool>;
    /// Side: both.
    /// Whether `state`'s block belongs to `class` (`block instanceof ...`), read from the game's
    /// exported block-behaviour tables (including mod blocks inheriting a vanilla template).
    /// None for an unknown state.
    #[access(Metadata)]
    fn block_state_block_class(&self, state: BlockState, class: BlockClass) -> Option<bool>;
    /// `PoiTypes.forState(state)`: the point-of-interest type identifier `state` belongs to
    /// (`minecraft:home` for a bed head, `minecraft:meeting` for a bell, `minecraft:librarian`
    /// for a lectern), including states mods added via `extend_poi_types`. None for a state
    /// in no POI type and for an unknown state.
    #[access(Metadata)]
    fn block_state_poi_type(&self, state: BlockState) -> Option<Identifier>;
    /// Side: both.
    /// `BlockState.getPistonPushReaction()`: how a piston treats the state, read from the
    /// already-resolved per-state reaction cache with no chunk load and no provider dispatch.
    /// None for an unknown state or while a `piston_push_reaction` provider is active.
    #[access(Metadata)]
    fn block_state_push_reaction(&self, state: BlockState) -> Option<PushReaction>;
    /// Side: both.
    /// `IBlockExtension.getEnchantPowerBonus` for the supplied state alone (at the fixed origin
    /// position, as the client particle table rebuild does): 1.0 in
    /// `#minecraft:enchantment_power_provider`, 0.0 otherwise, or the raw answer of any
    /// `enchant_power_bonus` provider (including non-finite values). None for an unknown state
    /// or while an `enchant_power_bonus` provider is active.
    #[access(Metadata)]
    fn block_state_enchant_power_bonus(&self, state: BlockState) -> Option<f32>;
    /// Side: server.
    /// Whether `state` would survive at `pos` (`BlockState.canSurvive(level, pos)`),
    /// using the same gameplay support, light (sky and block) and `BlockPart`
    /// (`can_survive`, `can_sustain_plant`, `may_place_on`, `fire_odds`) rules as
    /// placement and shape updates. Read-only: changes nothing and loads no chunks.
    /// Reads active and parked server levels. Returns `Err(LevelReadError::Stale)`
    /// for a stale or closed level handle, and `Err(LevelReadError::Unavailable)` on
    /// a client, for an unloaded or out-of-height position, an unloaded dependency,
    /// an unknown state, or when recursion prevents a complete Part evaluation.
    #[access(WorldOnly)]
    #[game_method(level_can_survive_read)]
    fn level_can_survive(
        &self,
        level: LevelRef,
        pos: [i32; 3],
        state: BlockState,
    ) -> Result<bool, LevelReadError>;
}
