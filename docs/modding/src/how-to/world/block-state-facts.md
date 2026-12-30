# Block-state facts

A `BlockState` is an API-owned value pairing a `BlockKey` with a block-local canonical ordinal, not a numeric engine state ID or a live object. Read facts without a world position on either side through `host.block_states()` (import `HostBlockStates`). The service reads the game's loaded tables. Fact queries and matching allocate nothing; `definition` copies the property data for the caller. Property operations on `BlockState` (`property`, `visit_properties`, `with`, `of`) borrow explicit immutable block metadata; `visit_properties` visits each property name and serialized value in name order without allocating, and `block()` and `ordinal()` need no host:

| Method | Vanilla |
|---|---|
| `replaceable(state) -> Option<bool>` | `BlockState.canBeReplaced()` |
| `destroy_speed(state) -> Option<f32>` | `BlockBehaviour.Properties.destroyTime` (`getDestroySpeed`): stone 1.5, -1 unbreakable |
| `sound(state) -> Option<BlockSoundType>` | `BlockState.getSoundType()`: volume, pitch and the break, step, place, hit and fall events |
| `has_block_entity(state) -> Option<bool>` | `BlockState.hasBlockEntity()` |
| `block_entity_type(state) -> Option<String>` | The block entity type id a placed block of this state gets (`minecraft:chest`, `minecraft:barrel`, `minecraft:sign`), the factory placement uses; for a mod's block, the type the mod declared for it; None with no block entity |
| `map_color(state) -> Option<u8>` | `BlockState.getMapColor`: the `MapColor.id` a map item colours a column by, 0 for none |
| `map_color_rgba(packed) -> Option<[u8; 4]>` | `MapColor.getColorFromPackedId`: shaded RGBA bytes for a packed map pixel (0 and undefined IDs are `[0, 0, 0, 0]`) |
| `light_emission(state) -> Option<u8>` | `BlockState.getLightEmission()`: glowstone 15 (a `dynamic_light` block's parts may answer otherwise at a position) |
| `friction(state) -> Option<f32>` | `Block.getFriction()`: 0.6 for most, ice 0.98 |
| `speed_factor(state) -> Option<f32>` | `Block.getSpeedFactor()`: 1.0 for most, 0.4 for soul sand and honey |
| `jump_factor(state) -> Option<f32>` | `Block.getJumpFactor()`: 1.0 for most, 0.5 for honey |
| `is_solid_render(state) -> Option<bool>` | `BlockState.isSolidRender()`: stone yes, glass no |
| `propagates_skylight_down(state) -> Option<bool>` | `BlockState.propagatesSkylightDown()`: air and glass yes, stone no |
| `is_air(state) -> Option<bool>` | `BlockState.isAir()`: engine per-state air flag (air and cave air yes, stone no), not `#minecraft:air` |
| `is_bonemealable(state) -> Option<bool>` | `instanceof BonemealableBlock`: wheat, oak saplings and grass blocks yes, stone no |
| `is_fire(state) -> Option<bool>` | `BlockTags.FIRE`: `minecraft:fire` and `minecraft:soul_fire` yes, air no |
| `requires_correct_tool(state) -> Option<bool>` | `BlockState.requiresCorrectToolForDrops()`: obsidian yes, dirt no |
| `is_correct_tool_for_drops(state, stack) -> Option<bool>` | `ItemStack.isCorrectToolForDrops(state)`: a wooden pickaxe for stone, not for obsidian |
| `block_class(state, class) -> Option<bool>` | `block instanceof ...`, read from the exported block-behaviour tables (`BlockClass::Fallable` covers falling blocks, brushable blocks, pointed dripstone, and mod blocks inheriting their templates) |
| `poi_type(state) -> Option<Identifier>` | `PoiTypes.forState(state)`: the POI type a state belongs to (`minecraft:home` for a bed head, `minecraft:meeting` for a bell, `minecraft:librarian` for a lectern), including states mods add via `extend_poi_types`; None when unclassified |
| `states_of(block) -> Option<BlockStateRange>` | `StateDefinition.getPossibleStates`, as owned values in canonical local-ordinal order |
| `definition(block)` | Property names and legal serialized values |
| `matches(state, block, constraints)` | Partial property match with typed invalid-property and invalid-value errors |
| `rotated(state, pos, rotation) -> Option<BlockState>` | `BlockState.rotate`, as a structure template turns a state it places at `pos`: facings, axes, stair and rail shapes, a sign's 16-step `rotation`, fence and wall sides; a mod block's `rotate` parts are asked, and a mod block without them turns as the vanilla block it was declared from |
| `mirrored(state, pos, mirror) -> Option<BlockState>` | `BlockState.mirror`, as a structure template mirrors a state it places at `pos`; a mod block's `mirror` parts are asked, and a mod block without them mirrors as the vanilla block it was declared from |

Use `StateConstraint` for each partial constraint; `StateMatchError` identifies an invalid property or value by index. `StateProperty` describes a property's legal values. These types are shared by state-definition services.

A player's whole answer is `player.has_correct_tool_for_drops(host, state)` (`Player.hasCorrectToolForDrops`: no tool needed, or the selected hotbar stack is a correct one). It is vanilla's rule alone: the `can_harvest_block` and `player_harvest_check` hooks are not asked, so their listeners may call it. For per-tick dig progress of a supplied state without placing it at `pos`, call `player.destroy_progress(host, level, pos, state)` (`BlockBehaviour.getDestroyProgress` with `Player.getDestroySpeed` and the harvest / `player_break_speed` hooks, using the player's selected hotbar slot; `0.0` for unbreakable states, and `None` from inside a harvest or break-speed listener). Whether the block at a position conducts redstone is `level.is_redstone_conductor(host, pos)` (`BlockState.isRedstoneConductor`), on a server, answered by the game's redstone engine; like the engine it ignores a block entity's live shape today, so an open shulker box still conducts. `is_bonemealable` only says what kind of block a state is: whether bone meal would work on the block at a position now is `level.is_valid_bonemeal_target(host, pos)` (`BonemealableBlock.isValidBonemealTarget`), on both sides. It says no for ripe wheat, asks the blocks of other mods, and grows nothing. As in vanilla, a client says no for saplings, azaleas and mushrooms, which only the server can judge.

A block's own dig time is the block part's `destroy_progress` (`BlockBehaviour.getDestroyProgress`, which a Java block overrides): return the share of the block one tick of the player's dig breaks, from `event.state` (`None` leaves the state to vanilla), and it replaces vanilla's. `event.vanilla` is vanilla's own answer for that player, state and position, with tool, enchantments, effects, water, ground, `can_harvest_block` and `player_break_speed` all included. It is the override's `super.getDestroyProgress(...)`, so the usual Java override, `super.getDestroyProgress(state, player, level, pos) * factor`, is `Some(event.vanilla * factor)`. Read the state through the side's host, so an ore can dig as fast as the rock it sits in:

```rust
fn destroy_progress(&self, host: HostSide<'_>, event: &mut DestroyProgressEvent) -> Option<f32> {
    let metadata = match &host {
        HostSide::Server(host) => host.block_states(),
        HostSide::Client(host) => host.block_states(),
    };
    (event.state.property(&metadata, "lit") == Ok(Some("true"))).then_some(1.0)
}
```

 It is asked on both sides every dig tick, so a client predicts its own progress: answer alike on both. `1.0` or more breaks in one tick; a negative or non-finite answer counts as `0.0`, which never breaks.

Queries return `None` for an unknown state or block, including an invalid local ordinal, and on a host with no game behind it (a mod's test double). The ordinal order is defined by the complete canonical property constraints, not by the engine's numeric enumeration.

## Fluid-state facts

Import `HostFluidStates` to reach `host.fluid_states()` on either owning side.
`definition(key)` returns `Some(FluidDefinition::World { default, properties })` for a world fluid,
`Some(FluidDefinition::TankOnly)` for a registered tank-only fluid, and `None` without a loaded registry.
The properties and typed default come from the loaded preparation, not a second vanilla table.
These metadata reads are available in setup, reload and world callbacks after the fluid keys resolve,
not during registration or configuration.

`validate(key, constraints)` checks partial `StateConstraint` values in input order without matching
any particular state. It returns `Result<(), FluidStateError>`: `UnknownProperty(index)`,
`InvalidValue(index)` or `Duplicate(index)` identifies the first offending input.
`NoWorldState` means the fluid is tank-only or the host has no definition; use `definition` to distinguish them.

`type_properties(key)` returns a `FluidTypeProperties` record, or `None` without a loaded registry or for
a key it doesn't hold; `host.fluid_key(name)` is `None` for an unknown name. The record is the same in every
level: `description_id`, `light_level`, `fall_distance_modifier`, and whether the fluid can push entities, be
swum in, drown, extinguish, hydrate and carry boats. Flowing forms answer as their source. The empty fluid and
tank-only fluids emit no light, do nothing to an entity and have a fall modifier of 1. Anything that depends on
a level, such as lava's current or source conversion, isn't in the record.
The record also carries three `Fluid` facts: `explosion_resistance` (100 for water, lava and a mod's
world fluid, 0 for the empty or a tank-only fluid), `randomly_ticks` (lava only) and `drip_particle`
(`minecraft:dripping_water` or `minecraft:dripping_lava`, none for the rest).

`legacy_block(state)` is `FluidState.createLegacyBlock`: the water, lava or mod-fluid block that holds a
fluid state (a source is level 0, a flowing amount is `8 - amount`, falling adds 8) and air for the empty
fluid. It is `None` for a state no fluid can be in: a tank-only fluid, an amount above 8, a zero amount
for anything but the empty fluid, or a source that isn't full.

What depends on a position is on `LevelRef`, not in this service: `fluid_tick_delay(host, fluid, pos)`
(water 5, lava 30 and 10 in the Nether, a mod fluid's as its `fluid_rules` parts change it there),
`fluid_height`, `fluid_height_for_camera` and `fluid_can_be_replaced_with(host, pos, fluid, direction)`.
`fluid_tick(server, pos)` runs a fluid's flow step immediately; `schedule_fluid_tick` queues one.

`FluidState::matches(constraints)` is a pure local check of carried vanilla fields. Unknown properties
or noncanonical serialized values return false. A falling source remains a source; a flowing state
of level 8 remains flowing. Empty constraints match any state. Validate separately for indexed errors.
Neither matching nor validation allocates; explicitly copying a definition may allocate.
Unresolved saved tank identities remain `FluidIdentity::Unresolved(handle)`, not world states or tank-only keys.
