// game-module-visibility: pub(crate)
//! The game-owned conversion boundary between API records and engine values.
//! Rust's orphan rule prevents foreign From/TryFrom implementations here.
//! The traits and the conversions that need no `Game` live in `horizon_gameplay::api_values`; what stays
//! here names `Game`, `GameLevel` or a client type.
#[cfg(test)]
use horizon_core::nbt::{JavaString, Tag};
pub(crate) use horizon_gameplay::api_values::{
    BlockEntitySnapshotError, StackReadError, TryIntoApi, TryIntoEngine,
    TryIntoEnginePreservingCount, block_metadata_table, finish_block_entity_writeback, stack_value,
    with_mod_held,
};
use horizon_items::items::{ItemStack as EngineStack, Items};
use mod_api::item::item_stack::{ItemStack as ApiStack, StackWriteError};
#[path = "api_values/aggregates.rs"]
pub(in crate::game) mod aggregates;
#[path = "api_values/block_edit.rs"]
pub(in crate::game) mod block_edit;
#[path = "api_values/block_state.rs"]
pub(in crate::game) mod block_state;

pub(crate) fn block_jump_factor(
    context: &horizon_world::native_load_context::LoopContext,
    state: horizon_world::registry::BlockStateId,
    factor: &mut f32,
) {
    if !block_state::block_listens(mod_api::HookId::BlockJumpFactor, state) {
        return;
    }
    let Ok(state) = state.try_into_api() else {
        return;
    };
    mod_api::dispatch_block_jump_factor(
        &horizon_client_render::api_context::LoopReader(context).context(),
        state,
        factor,
    );
}
pub(crate) fn block_speed_factor(
    context: &horizon_world::native_load_context::LoopContext,
    state: horizon_world::registry::BlockStateId,
    factor: &mut f32,
) {
    if !block_state::block_listens(mod_api::HookId::BlockSpeedFactor, state) {
        return;
    }
    let Ok(state) = state.try_into_api() else {
        return;
    };
    mod_api::dispatch_block_speed_factor(
        &horizon_client_render::api_context::LoopReader(context).context(),
        state,
        factor,
    );
}
pub(crate) fn is_ladder(
    context: &horizon_world::native_load_context::LoopContext,
    entity: u32,
    pos: horizon_core::position::BlockPos,
    state: horizon_world::registry::BlockStateId,
    ladder: &mut bool,
) {
    if !block_state::block_listens(mod_api::HookId::IsLadder, state) {
        return;
    }
    let Ok(state) = state.try_into_api() else {
        return;
    };
    mod_api::dispatch_is_ladder(
        &horizon_client_render::api_context::LoopReader(context).context(),
        entity,
        pos,
        state,
        ladder,
    );
}

/// Resolve the metadata default through the sole numeric reverse index, without allocation.
pub(crate) fn default_state(
    block: mod_api::BlockKey,
) -> Option<horizon_world::registry::BlockStateId> {
    use mod_api::BlockMetadata;
    let metadata = mod_api::__private::block_definitions()?;
    let value = mod_api::BlockState::from(metadata.of(block, &[]).ok()?);
    block_state::current().ok()?.to_engine(value).ok()
}

pub(crate) fn behavior_block(
    block: mod_api::BlockKey,
    behaviours: &horizon_world::level::Behaviours,
) -> Option<horizon_world::level::states::BlockId> {
    Some(behaviours.block(default_state(block)?))
}
pub(crate) use super::native_ground::alter_ground;
pub(in crate::game) use super::native_worldgen::prepare as prepare_block_states;
pub(in crate::game) use block_state::install as install_block_states;
#[cfg(test)]
#[path = "api_values/inside_write.rs"]
mod inside_write;
#[cfg(test)]
#[path = "api_values/landing_write.rs"]
mod landing_write;
#[path = "api_values/recipe_inputs.rs"]
pub(in crate::game) mod recipe_inputs;

/// Publish a loaded item table's registry identities: the item keys in the table's
/// command-registry order, then the enchantment keys in the loaded registry's order.
/// Both tables load together, so one call keeps the two orderings from drifting.
pub(in crate::game) fn resolve_item_registry(items: &crate::items::Items) -> Result<(), String> {
    mod_api::__private::resolve_items(items.registry_order.iter().map(|id| &**id)).map_err(
        |errors| {
            errors
                .into_iter()
                .map(|error| format!("mod {} requested unknown item {}", error.mod_id, error.id))
                .collect::<Vec<_>>()
                .join("\n")
        },
    )?;
    resolve_enchantment_registry(items)
}

/// Publish the loaded enchantment registry's keys in `RegistryDataLoader`'s order,
/// separately for a path that reloads only the data-pack tables.
pub(in crate::game) fn resolve_enchantment_registry(
    items: &crate::items::Items,
) -> Result<(), String> {
    mod_api::__private::resolve_enchantments(items.enchantments.list.iter().map(|entry| &*entry.id))
        .map_err(|errors| errors.join("\n"))
}

/// Publish immutable metadata with completed keys before any mesh tables or callbacks use it.
/// Registry definitions do not change on pack reload; world-number mappings are separate.
pub(in crate::game) fn resolve_block_definitions(
    registry: &horizon_world::registry::BlockRegistry,
) -> Result<(), String> {
    // Without installed parts the completed keys land in one process-wide table that keeps the
    // first registry resolved; in a test process that is whichever test got there first, so a
    // test that installed no parts gets its own empty installation, as tests do their mods.
    #[cfg(test)]
    if !mod_api::__private::parts_installation::parts_installed() {
        mod_platform::__private::part_tests::install_parts_fixture(&[])
            .map_err(|errors| errors.join("\n"))?;
    }
    block_state::clear();
    if mod_api::__private::block_definitions().is_some() {
        return bind_worker_blocks(registry);
    }
    let mut blocks = std::collections::BTreeMap::<_, Vec<_>>::new();
    // The map is sorted for lookup, but keys publish in registry order: the
    // first state that names a block is that block's registration position.
    let mut ordered = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for index in 0..registry.len() {
        let state = registry
            .state(horizon_world::registry::BlockStateId(index as u32))
            .expect("registry index is in bounds");
        if seen.insert(state.name.as_str()) {
            ordered.push(state.name.as_str());
        }
        blocks
            .entry(state.name.as_str())
            .or_default()
            .push((index, &state.properties));
    }
    mod_api::__private::resolve_block_keys(ordered, |name| {
        let states = &blocks[name];
        let default = registry
            .default_state(name)
            .expect("registry owns block defaults");
        let ordinal = states
            .iter()
            .position(|(index, _)| *index == default.0 as usize)
            .expect("default belongs to block");
        let states: Vec<std::collections::BTreeMap<_, _>> = states
            .iter()
            .map(|(_, properties)| {
                properties
                    .iter()
                    .map(|(name, value)| (name.clone(), value.clone()))
                    .collect()
            })
            .collect();
        let states: Vec<_> = states.iter().collect();
        horizon_mod_runtime::block_definitions::BlockDefinition::new(&states, ordinal as u16)
            .map_err(|error| format!("block {name}: {error:?}"))
    })
    .map_err(|errors| errors.join("\n"))?;
    bind_worker_blocks(registry)
}

fn bind_worker_blocks(registry: &horizon_world::registry::BlockRegistry) -> Result<(), String> {
    block_state::bind(registry)?;
    let index = block_state::current().map_err(|error| format!("worker index: {error:?}"))?;
    let retained =
        super::native_worldgen::retain(registry, index).inspect_err(|_| block_state::clear())?;
    block_state::install(retained);
    Ok(())
}

#[cfg(test)]
#[test]
fn a_test_without_parts_resolves_its_own_blocks_after_another_resolved_fewer() {
    // Another test thread, with no parts installed, resolves a registry of air alone first.
    std::thread::spawn(|| {
        let air =
            r#"{"defaults":{"minecraft:air":0},"states":[["air",true,false,"","minecraft:air"]]}"#;
        let air = horizon_world::registry::BlockRegistry::from_facts_json(air.as_bytes()).unwrap();
        resolve_block_definitions(&air).unwrap();
    })
    .join()
    .unwrap();
    // This one, with no parts installed either, still resolves its own block.
    let own = r#"{"defaults":{"minecraft:air":0,"regression:own_block":1},"states":[
        ["air",true,false,"","minecraft:air"],
        ["b",false,false,"","regression:own_block"]
    ]}"#;
    let own = horizon_world::registry::BlockRegistry::from_facts_json(own.as_bytes()).unwrap();
    resolve_block_definitions(&own).unwrap();
    let state = own
        .state(horizon_world::registry::BlockStateId(1))
        .unwrap()
        .try_into_api();
    assert!(state.is_ok(), "{state:?}");
}

#[cfg(test)]
#[test]
fn block_definition_import_preserves_defaults_and_is_immutable_after_load() {
    let facts = r#"{"defaults":{"minecraft:air":0,"minecraft:stairs":2},"states":[
        ["air",true,false,"","minecraft:air"],
        ["s",false,false,"",{"id":"minecraft:stairs","properties":{"facing":"north"}}],
        ["s",false,false,"",{"id":"minecraft:stairs","properties":{"facing":"east"}}]
    ]}"#;
    mod_platform::__private::part_tests::install_parts_fixture(&[]).unwrap();
    let registry =
        horizon_world::registry::BlockRegistry::from_facts_json(facts.as_bytes()).unwrap();
    resolve_block_definitions(&registry).unwrap();
    let blocks = mod_api::__private::block_definitions().unwrap();
    let key = blocks.names.slot("minecraft:stairs").unwrap() as usize;
    assert_eq!(blocks.definitions[key].of(&[]), Ok(1));
    assert_eq!(
        blocks.definitions[key].property(0, "facing"),
        Ok(Some("north"))
    );
    assert_eq!(
        blocks.definitions[key].property(1, "facing"),
        Ok(Some("east"))
    );
    let changed = facts.replace("east", "south");
    let registry =
        horizon_world::registry::BlockRegistry::from_facts_json(changed.as_bytes()).unwrap();
    assert!(resolve_block_definitions(&registry).is_err());
    assert_eq!(
        mod_api::__private::block_definitions().unwrap().definitions[key].property(1, "facing"),
        Ok(Some("east"))
    );
}

#[path = "api_values/item_snapshot.rs"]
mod item_snapshot;
pub(in crate::game) use item_snapshot::ItemBoundary;

#[cfg(test)]
#[test]
fn block_values_keep_frozen_ordinals_when_world_state_ids_reorder() {
    use horizon_world::registry::{BlockRegistry, BlockStateId};
    mod_platform::__private::part_tests::install_parts_fixture(&[]).unwrap();
    let first = r#"{"defaults":{"minecraft:air":0,"minecraft:stairs":2},"states":[["air",true,false,"","minecraft:air"],["s",false,false,"",{"id":"minecraft:stairs","properties":{"facing":"north"}}],["s",false,false,"",{"id":"minecraft:stairs","properties":{"facing":"east"}}]]}"#;
    let first = BlockRegistry::from_facts_json(first.as_bytes()).unwrap();
    resolve_block_definitions(&first).unwrap();
    let reordered = r#"{"defaults":{"minecraft:air":0,"minecraft:stairs":1},"states":[["air",true,false,"","minecraft:air"],["s",false,false,"",{"id":"minecraft:stairs","properties":{"facing":"east"}}],["s",false,false,"",{"id":"minecraft:stairs","properties":{"facing":"north"}}]]}"#;
    let reordered = BlockRegistry::from_facts_json(reordered.as_bytes()).unwrap();
    resolve_block_definitions(&reordered).unwrap();
    let east = reordered
        .state(BlockStateId(1))
        .unwrap()
        .try_into_api()
        .unwrap();
    let north = reordered
        .state(BlockStateId(2))
        .unwrap()
        .try_into_api()
        .unwrap();
    let metadata = block_metadata_table().unwrap();
    assert_eq!(east.ordinal(), 1);
    assert_eq!(north.ordinal(), 0);
    assert_eq!(east.property(metadata.as_ref(), "facing"), Ok(Some("east")));
    assert_eq!(
        north.property(metadata.as_ref(), "facing"),
        Ok(Some("north"))
    );
    let mut invalid = reordered.state(BlockStateId(1)).unwrap().clone();
    invalid.properties.insert("facing".into(), "south".into());
    assert_eq!(
        invalid.try_into_api(),
        Err(mod_api::BlockStateError::InvalidValue(0))
    );
    invalid.name = "missing:block".into();
    assert_eq!(
        invalid.try_into_api(),
        Err(mod_api::BlockStateError::UnknownBlock)
    );
}

/// Prepare callback data before mesh construction; workers never convert engine records.
pub(in crate::game) fn mod_tint_values(
    _registry: &horizon_world::registry::BlockRegistry,
) -> Result<Option<crate::mesher::ModTintValues>, String> {
    if !crate::mesher::has_custom_block_tint_sources()
        && !crate::mesher::has_section_geometry()
        && !crate::mesher::has_face_sprite_pickers()
    {
        return Ok(None);
    }
    let metadata =
        block_metadata_table().map_err(|error| format!("block tint metadata: {error:?}"))?;
    let states = block_state::snapshot().map_err(|error| format!("block tint state: {error:?}"))?;
    Ok(Some(crate::mesher::ModTintValues { states, metadata }))
}

impl super::Game<'_> {
    pub(in crate::game) fn block_metadata_name(
        &self,
        block: mod_api::BlockKey,
    ) -> Result<&str, mod_api::BlockStateError> {
        mod_api::BlockMetadata::name(
            super::native_worldgen::WorkerResources::definitions(&self.pack.assets.registry)?,
            block,
        )
    }
    pub(in crate::game) fn block_metadata_property(
        &self,
        state: mod_api::BlockStateRecord,
        name: &str,
    ) -> Result<Option<&str>, mod_api::BlockStateError> {
        mod_api::BlockMetadata::property(
            super::native_worldgen::WorkerResources::definitions(&self.pack.assets.registry)?,
            state,
            name,
        )
    }
    pub(in crate::game) fn block_metadata_visit_properties(
        &self,
        state: mod_api::BlockStateRecord,
        visit: &mut dyn FnMut(&str, &str),
    ) -> Result<(), mod_api::BlockStateError> {
        mod_api::BlockMetadata::visit_properties(
            super::native_worldgen::WorkerResources::definitions(&self.pack.assets.registry)?,
            state,
            visit,
        )
    }
    pub(in crate::game) fn block_metadata_with(
        &self,
        state: mod_api::BlockStateRecord,
        name: &str,
        value: &str,
    ) -> Result<mod_api::BlockStateRecord, mod_api::BlockStateError> {
        mod_api::BlockMetadata::with(
            super::native_worldgen::WorkerResources::definitions(&self.pack.assets.registry)?,
            state,
            name,
            value,
        )
    }
    pub(in crate::game) fn block_metadata_of(
        &self,
        block: mod_api::BlockKey,
        properties: &[mod_api::StateConstraint],
    ) -> Result<mod_api::BlockStateRecord, mod_api::BlockStateError> {
        mod_api::BlockMetadata::of(
            super::native_worldgen::WorkerResources::definitions(&self.pack.assets.registry)?,
            block,
            properties,
        )
    }
}

/// Normalize an existing game write's answer without changing its implementation.
/// Generated API forwarders add the checked-input refusal around successful native answers.
pub(in crate::game) trait IntoWriteResult {
    type Value;
    type Error;
    fn into_write_result(self) -> Result<Self::Value, Self::Error>;
}
impl<T> IntoWriteResult for Option<T> {
    type Value = Self;
    type Error = StackWriteError;
    fn into_write_result(self) -> Result<Self, Self::Error> {
        Ok(self)
    }
}
impl<T, E> IntoWriteResult for Result<T, E> {
    type Value = T;
    type Error = E;
    fn into_write_result(self) -> Self {
        self
    }
}
macro_rules! write_answers {
    ($($ty:ty),* $(,)?) => { $(
        impl IntoWriteResult for $ty {
            type Value = Self;
            type Error = StackWriteError;
            fn into_write_result(self) -> Result<Self, Self::Error> { Ok(self) }
        }
    )* };
}
write_answers!(bool, u32, ());

/// Tests use the production snapshot conversion, never a second fixture codec.
#[cfg(test)]
pub(in crate::game) fn test_snapshot<T: TryIntoApi + ?Sized>(value: &T) -> T::Api
where
    T::Error: std::fmt::Debug,
{
    value
        .try_into_api()
        .expect("fixture snapshot has resolved item keys and a nonempty count")
}

#[cfg(test)]
#[path = "api_values/content_declarations.rs"]
mod content_declarations;
pub(in crate::game) use horizon_gameplay::api_values::content_declarations::push_reaction;

#[cfg(test)]
#[path = "api_values/stack_count.rs"]
mod stack_count;

/// Execute a native write and preserve its answer, including unit and original errors.
pub(in crate::game) fn call_write<W: IntoWriteResult>(
    call: impl FnOnce() -> W,
) -> Result<W::Value, W::Error> {
    call().into_write_result()
}

/// Convert a successful stack-bearing write answer through its original error channel.
pub(in crate::game) fn call_stack_write<W>(
    call: impl FnOnce() -> W,
) -> Result<<W::Value as TryIntoApi>::Api, W::Error>
where
    W: IntoWriteResult,
    W::Value: TryIntoApi<Error = StackReadError>,
    W::Error: From<StackWriteError>,
{
    call_write(call)?
        .try_into_api()
        .map_err(|error| error.into_write_error().into())
}

/// Convert a successful block-state write answer through its original error channel.
pub(in crate::game) fn call_state_write<W>(
    call: impl FnOnce() -> W,
) -> Result<<W::Value as TryIntoApi>::Api, W::Error>
where
    W: IntoWriteResult,
    W::Value: TryIntoApi<Error = mod_api::BlockStateError>,
    W::Error: From<mod_api::BlockStateError>,
{
    call_write(call)?.try_into_api().map_err(Into::into)
}

impl TryIntoApi for super::spill::BlockItemDrop {
    type Api = mod_api::ItemDrop;
    type Error = StackReadError;
    fn try_into_api(&self) -> Result<Self::Api, Self::Error> {
        Ok(self.state.to_api(mod_api::ItemDrop::new(
            self.stack.try_into_api()?,
            self.position,
            self.velocity,
            self.pickup_delay,
        )))
    }
}

/// Edited drops back as engine drops, as `Vec<ItemDrop>::try_into_engine` would. The engine type is
/// the game's own, so this cannot be a `TryIntoEngine` impl on `ItemDrop`: the trait and the type
/// both live in other crates.
pub(in crate::game) fn item_drops_into_engine(
    drops: &[mod_api::ItemDrop],
    items: &Items,
) -> Result<Vec<super::spill::BlockItemDrop>, StackWriteError> {
    drops
        .iter()
        .map(|drop| {
            let stack = drop.stack.try_into_engine(items)?;
            Ok(super::spill::BlockItemDrop::from_api(drop, stack))
        })
        .collect()
}

/// Install the engine-facing callbacks; snapshots never enter engine storage.
pub(crate) fn install_stack_hooks() {
    crate::native_stack_hooks::install(crate::native_stack_hooks::StackHooks {
        ingredient_test: |context, kind, data, stack, accept| {
            if !mod_api::__private::listened(mod_api::HookId::IngredientTest) {
                return;
            }
            if let Ok(stack) = stack.try_into_api() {
                horizon_client::crafting::native_hooks::native_ingredient_test(
                    context, kind, data, &stack, accept,
                );
            }
        },
        enchantments: |stack, target, value| {
            if !mod_api::__private::listened(mod_api::HookId::GetEnchantmentLevel) {
                return;
            }
            if let Ok(stack) = stack.try_into_api() {
                mod_api::item::enchantments::native_get_enchantment_level(&stack, target, value);
            }
        },
        attributes: |stack, value| {
            if !mod_api::__private::listened(mod_api::HookId::ItemAttributeModifier) {
                return;
            }
            if let Ok(stack) = stack.try_into_api() {
                mod_api::item::item_attributes::native_item_attribute_modifier(&stack, value);
            }
        },
    });
}

fn pending_map(stack: &EngineStack) -> bool {
    &*stack.item == "minecraft:filled_map"
        && stack
            .data()
            .is_some_and(|d| d.map_post_processing.is_some())
}

struct ApiSlot<'a> {
    engine: &'a mut dyn crate::menu::SlotView,
    direction: mod_api::StackedOnOtherDirection,
    invalid: bool,
    assigned: bool,
}
impl mod_api::item::menu::SlotView for ApiSlot<'_> {
    fn stacking_direction(&self) -> mod_api::StackedOnOtherDirection {
        self.direction
    }
    fn item(&self) -> Option<ApiStack> {
        self.engine.item().and_then(|s| s.try_into_api().ok())
    }
    fn may_place(&self, stack: &ApiStack) -> bool {
        stack_value(stack).is_ok_and(|s| self.engine.may_place(&s))
    }
    fn may_pickup(&self) -> bool {
        self.engine.may_pickup()
    }
    fn allow_modification(&self) -> bool {
        self.engine.allow_modification()
    }
    fn set(&mut self, stack: Option<ApiStack>) {
        let value = match stack
            .as_ref()
            .map(|s| s.try_into_engine(self.engine.items()))
            .transpose()
        {
            Ok(s) => s,
            Err(_) => {
                self.invalid = true;
                return;
            }
        };
        // Reject before a later safe_take in this listener can extract an
        // unsupported preview. The enclosing edit rolls back the cursor too.
        if value.as_ref().is_some_and(pending_map) && !self.engine.accepts_pending_map() {
            self.invalid = true;
            return;
        }
        self.assigned = true;
        self.engine.set(value);
    }
    fn safe_insert(&mut self, stack: Option<ApiStack>, count: u32) -> Option<ApiStack> {
        let value = match stack
            .as_ref()
            .map(|s| s.try_into_engine(self.engine.items()))
            .transpose()
        {
            Ok(s) => s,
            Err(_) => {
                self.invalid = true;
                return stack;
            }
        };
        if let Some(input) = value.as_ref()
            && count > 0
            && pending_map(input)
        {
            if !self.engine.accepts_pending_map() {
                return stack;
            }
            if self.engine.handout_maps(false).is_some() {
                // `safe_insert` compares the actual destination components, not the preview.
                // A partial fit leaves the original directive on the caller's remainder.
                let mut left = input.count;
                self.engine.with_staged(&mut |slot| {
                    let mut candidate = input.clone();
                    let made =
                        crate::menu::Menu::map_crafted(slot.handout_maps(false), &mut candidate);
                    left = slot
                        .safe_insert(Some(candidate.clone()), count)
                        .map_or(0, |s| s.count);
                    if made && left < input.count {
                        slot.record_handout(&candidate, input.count - left);
                    }
                    left < input.count
                });
                return stack.filter(|_| left > 0).map(|mut stack| {
                    stack.set_count(left).expect("positive remainder");
                    stack
                });
            }
        }
        match self.engine.safe_insert(value, count).try_into_api() {
            Ok(value) => value,
            Err(_) => {
                self.invalid = true;
                None
            }
        }
    }
    fn safe_take(&mut self, count: u32, max: u32) -> Option<ApiStack> {
        match self.engine.safe_take(count, max).try_into_api() {
            Ok(value) => value,
            Err(_) => {
                self.invalid = true;
                None
            }
        }
    }
}
/// Adapt a player's block menu `stillValid` check; the game asks only for a menu
/// whose type has a part answering it (`menu_still_valid_listens`, when it opened).
pub(crate) fn menu_still_valid(
    context: &horizon_world::native_load_context::LoopContext,
    player: u128,
    menu: &str,
    pos: [i32; 3],
    eye: [f64; 3],
    valid: &mut bool,
) {
    let reader = horizon_client_render::api_context::LoopReader(context);
    let context = reader.context();
    mod_api::dispatch_menu_still_valid(&context, player, menu, pos, eye, valid);
}
/// Adapt a player's blockless mod menu `stillValid` check; the game asks only for a menu
/// whose type has a part answering it (`blockless_menu_still_valid_listens`, when it opened).
pub(crate) fn blockless_menu_still_valid(
    context: &horizon_world::native_load_context::LoopContext,
    player: u128,
    menu: &str,
    pos: Option<[i32; 3]>,
    eye: [f64; 3],
    valid: &mut bool,
) {
    let reader = horizon_client_render::api_context::LoopReader(context);
    let context = reader.context();
    mod_api::dispatch_blockless_menu_still_valid(&context, player, menu, pos, eye, valid);
}

pub(crate) fn stacked_on_other(
    context: &horizon_world::native_load_context::LoopContext,
    event: &mut crate::menu::StackedOnOther<'_>,
    canceled: &mut bool,
) {
    let target_item: Option<std::sync::Arc<str>> = match event.direction {
        mod_api::StackedOnOtherDirection::Event => {
            if !mod_api::__private::listened(mod_api::HookId::ItemStackedOnOther) {
                return;
            }
            None
        }
        mod_api::StackedOnOtherDirection::CarriedOnOther => {
            if !mod_api::__private::has_part_hook(mod_api::HookId::ItemStackedOnOther) {
                return;
            }
            let Some(item) = event.carried.0.as_ref().map(|s| s.item.clone()) else {
                return;
            };
            Some(item)
        }
        mod_api::StackedOnOtherDirection::OtherStackedOnMe => {
            if !mod_api::__private::has_part_hook(mod_api::HookId::ItemStackedOnOther) {
                return;
            }
            let Some(item) = event.clicked.item().map(|s| s.item) else {
                return;
            };
            Some(item)
        }
    };
    let Ok(mut carried) = event.carried.0.try_into_api() else {
        return;
    };
    let mut candidate_canceled = *canceled;
    let mut cancellation_result = event.cancellation_result;
    let mut admitted = None;
    let mut run = |clicked: &mut dyn crate::menu::SlotView| {
        let before = clicked.item();
        let mut slot = ApiSlot {
            engine: clicked,
            direction: event.direction,
            invalid: false,
            assigned: false,
        };
        let mut api = mod_api::item::menu::StackedOnOther {
            player: event.player,
            player_entity_id: event.player_entity_id,
            slot: event.slot,
            container: event.container,
            container_slot: event.container_slot,
            primary: event.primary,
            carried: mod_api::item::menu::CarriedAccess(&mut carried),
            clicked: &mut slot,
            cancellation_result,
        };
        let reader = horizon_client_render::api_context::LoopReader(context);
        let loop_ctx = reader.context();
        match target_item.as_deref() {
            None => mod_api::dispatch_item_stacked_on_other(
                &loop_ctx,
                &mut api,
                &mut candidate_canceled,
            ),
            Some(item) => mod_api::dispatch_item_stacked_on_other_part(
                item,
                &loop_ctx,
                &mut api,
                &mut candidate_canceled,
            ),
        }
        cancellation_result = api.cancellation_result;
        if slot.invalid {
            return false;
        }
        let current = slot.engine.item();
        let Ok(slot_value) = current.try_into_api() else {
            return false;
        };
        if slot_value.try_into_engine(slot.engine.items()).is_err() {
            return false;
        }
        match carried
            .as_ref()
            .map(|stack| stack.try_into_engine(slot.engine.items()))
            .transpose()
        {
            Ok(mut value) => {
                // Both writes have passed the registry and count checks. A listener that
                // only reads, or shrinks a stack in place, hasn't handed out a result.
                if slot.assigned
                    && let Some(mut item) = current
                    && !before
                        .as_ref()
                        .is_some_and(|old| old.same_item_same_components(&item))
                    && crate::menu::Menu::map_crafted(slot.engine.handout_maps(false), &mut item)
                {
                    slot.engine.record_handout(&item, item.count);
                    slot.engine.set(Some(item));
                }
                if let Some(item) = &mut value
                    && !event
                        .carried
                        .0
                        .as_ref()
                        .is_some_and(|old| old.same_item_same_components(item))
                    && crate::menu::Menu::map_crafted(slot.engine.handout_maps(true), item)
                {
                    slot.engine.record_handout(item, item.count);
                }
                admitted = Some(value);
                true
            }
            Err(_) => false,
        }
    };
    let accepted = event.clicked.with_staged(&mut run);
    if accepted {
        *event.carried.0 = admitted.expect("an accepted cursor");
        event.cancellation_result = cancellation_result;
        *canceled = candidate_canceled;
    }
}

impl super::Game<'_> {
    pub(in crate::game) fn api_anvil_update(
        &mut self,
        player: u128,
        entity: i32,
        pos: [i32; 3],
        value: &mut crate::menu::AnvilUpdate,
        cancel: &mut bool,
    ) {
        let Ok(mut api) = value.try_into_api() else {
            return;
        };
        let original = api.clone();
        self.native_anvil_update(player, entity, pos, &mut api, cancel);
        if api == original {
            return;
        }
        match api.try_into_engine(self.items()) {
            Ok(result) => *value = result,
            Err(_) => *cancel = true,
        }
    }
    pub(in crate::game) fn api_grindstone_place(
        &mut self,
        player: u128,
        entity: i32,
        pos: [i32; 3],
        value: &mut crate::menu::GrindstonePlace,
        cancel: &mut bool,
    ) {
        let Ok(mut api) = value.try_into_api() else {
            return;
        };
        let original = api.clone();
        self.native_grindstone_place(player, entity, pos, &mut api, cancel);
        if api == original {
            return;
        }
        match api.try_into_engine(self.items()) {
            Ok(result) => *value = result,
            Err(_) => *cancel = true,
        }
    }
    pub(in crate::game) fn api_grindstone_take(
        &mut self,
        player: u128,
        entity: i32,
        pos: [i32; 3],
        value: &mut crate::menu::GrindstoneTake,
        cancel: &mut bool,
    ) {
        let Ok(mut api) = value.try_into_api() else {
            return;
        };
        let original = api.clone();
        self.native_grindstone_take(player, entity, pos, &mut api, cancel);
        if api == original {
            return;
        }
        match api.try_into_engine(self.items()) {
            Ok(result) => *value = result,
            Err(_) => *cancel = true,
        }
    }
    pub(in crate::game) fn api_anvil_craft_pre(
        &mut self,
        player: u128,
        name: &str,
        pos: [i32; 3],
        value: &crate::menu::AnvilCraft,
        cancel: &mut bool,
    ) {
        if let Ok(api) = value.try_into_api() {
            self.native_anvil_craft_pre(player, name, pos, &api, cancel);
        }
    }
    pub(in crate::game) fn api_anvil_craft_post(
        &mut self,
        player: u128,
        name: &str,
        pos: [i32; 3],
        value: &crate::menu::AnvilCraft,
    ) {
        if let Ok(api) = value.try_into_api() {
            self.native_anvil_craft_post(player, name, pos, &api);
        }
    }
}

#[cfg(test)]
#[path = "api_values/attribute_boundary_tests.rs"]
mod attribute_boundary_tests;

#[cfg(test)]
#[path = "api_values/enchantment_boundary_tests.rs"]
mod enchantment_boundary_tests;

#[cfg(test)]
pub(in crate::game) fn prepare_stack_boundary_tests() {
    install_stack_hooks();
    install_parts(&[]).unwrap();
    mod_api::__private::resolve_items([
        "minecraft:iron_sword",
        "minecraft:stick",
        "minecraft:diamond_sword",
        "minecraft:netherite_chestplate",
        "minecraft:diamond_chestplate",
        "minecraft:potion",
        "minecraft:bundle",
        "minecraft:stone",
        "minecraft:dirt",
    ])
    .unwrap();
}

#[cfg(test)]
#[path = "api_values/brewed_boundary_tests.rs"]
mod brewed_boundary_tests;

#[cfg(test)]
#[path = "api_values/anvil_craft_boundary_tests.rs"]
mod anvil_craft_boundary_tests;

impl super::Game<'_> {
    pub(in crate::game) fn api_block_entity_update_tag(
        pos: [i32; 3],
        level: mod_api::LevelRef,
        entity: &crate::containers::ModBlockEntity,
        tag: &mut Option<horizon_core::nbt::Compound>,
    ) {
        if !mod_api::__private::has_part_hook(mod_api::HookId::BlockEntityUpdateTag) {
            return;
        }
        if let Ok(api) = entity.try_into_api() {
            Self::native_block_entity_update_tag(pos, level, &api, tag);
        }
    }
    /// `BlockEntity.collectImplicitComponents` of the mod block entity at `pos`: the components
    /// its Part adds to the ones it collects. None for any other block entity, and for one whose
    /// Part adds none.
    pub(in crate::game) fn mod_entity_components(
        &self,
        pos: [i32; 3],
    ) -> Option<horizon_core::nbt::Compound> {
        Self::mod_entity_components_in(&self.world, pos, || self.level(self.dim.id()))
    }
    /// [`Self::mod_entity_components`] for a caller that holds the world alone.
    pub(in crate::game) fn mod_entity_components_in(
        world: &horizon_client::world::World,
        pos: [i32; 3],
        level: impl FnOnce() -> Option<mod_api::LevelRef>,
    ) -> Option<horizon_core::nbt::Compound> {
        if !mod_api::__private::has_part_hook(mod_api::HookId::BlockEntityCollectComponents) {
            return None;
        }
        let Some(crate::containers::BlockEntity::Mod(entity)) =
            world.block_entities.get(&(pos[0], pos[1], pos[2]))
        else {
            return None;
        };
        let (Some(level), Ok(api)) = (level(), entity.try_into_api()) else {
            return None;
        };
        let mut added = None;
        Self::native_block_entity_collect_components(pos, level, &api, &mut added);
        added.filter(|added| !added.is_empty())
    }
    pub(in crate::game) fn api_block_entity_submit(
        &self,
        pos: [i32; 3],
        block: &str,
        state: horizon_world::registry::BlockStateId,
        entity: &crate::containers::ModBlockEntity,
        draw: &mut super::native_block_entity_draw::BlockEntityDraw,
    ) {
        if !mod_api::__private::has_part_hook(mod_api::HookId::BlockEntitySubmit) {
            return;
        }
        if let Ok(api) = entity.try_into_api() {
            self.native_block_entity_submit(pos, block, state, &api, draw);
        }
    }
    pub(in crate::game) fn api_block_entity_render_bounding_box(
        &self,
        pos: [i32; 3],
        block: &str,
        state: horizon_world::registry::BlockStateId,
        entity: &crate::containers::ModBlockEntity,
        bounds: &mut [f32; 6],
    ) {
        if !mod_api::__private::has_part_hook(mod_api::HookId::BlockEntityRenderBoundingBox) {
            return;
        }
        if let Ok(api) = entity.try_into_api() {
            self.native_block_entity_render_bounding_box(pos, block, state, &api, bounds);
        }
    }
    /// Shared click metadata borrows the already-converted API snapshot for this call.
    pub(in crate::game) fn block_click<'a>(
        &mut self,
        hit: &super::Hit,
        hand: mod_api::Hand,
        stack: Option<&'a ApiStack>,
    ) -> mod_api::BlockClick<'a> {
        let (player, player_entity_id) = self.native_clicker();
        mod_api::BlockClick::from(mod_api::__private::built::BlockClick {
            side: if self.remote.is_some() {
                mod_api::LogicalSide::Client
            } else {
                mod_api::LogicalSide::Server
            },
            dimension: self.dim.level(),
            pos: hit.pos,
            hit: hit.native(),
            hand,
            stack,
            player,
            player_entity_id,
        })
    }

    pub(in crate::game) fn api_menu_button(
        &mut self,
        menu: &str,
        context: &mod_api::item::menu::MenuButtonClickContext,
        entity: Option<&mut crate::containers::ModBlockEntity>,
        carried: &mut Option<EngineStack>,
        legacy: Option<&mod_api::item::menu::MenuButtonContext>,
        valid: impl FnOnce(&Self) -> bool,
    ) {
        if !mod_api::__private::has_part_hook(mod_api::HookId::MenuButtonClick)
            && (legacy.is_none()
                || (!mod_api::__private::has_part_hook(mod_api::HookId::MenuButton)
                    && !mod_api::__private::has_part_hook(mod_api::HookId::MenuButtonValid)))
        {
            return;
        }
        let Ok(mut cursor) = carried.try_into_api() else {
            return;
        };
        let mut api_entity = match entity {
            Some(entity) => {
                let Ok(api) = entity.try_into_api() else {
                    return;
                };
                let revision = api.revision();
                Some((entity, api, revision))
            }
            None => None,
        };
        let original = cursor.clone();
        if let (Some(context), Some((_, api, _))) = (legacy, api_entity.as_mut()) {
            let mut cancel = false;
            self.native_menu_button_valid(context, api, &mut cancel);
            if cancel {
                return;
            }
            self.native_menu_button(context, api, &mut cursor);
        }
        self.native_menu_button_click(
            menu,
            context,
            api_entity.as_mut().map(|(_, api, _)| api),
            &mut cursor,
        );
        if !valid(self) {
            return;
        }
        let cursor = if cursor == original {
            Ok(None)
        } else {
            cursor
                .try_into_engine(self.items())
                .map(Some)
                .map_err(|_| BlockEntitySnapshotError::InvalidStack)
        };
        match api_entity {
            Some((entity, api, revision)) => {
                if let Ok(Some(cursor)) = finish_block_entity_writeback(
                    entity,
                    &api,
                    revision,
                    self.items(),
                    "menu_button",
                    cursor,
                ) {
                    *carried = cursor;
                }
            }
            None => match cursor {
                Ok(Some(cursor)) => *carried = cursor,
                Ok(None) => {}
                Err(error) => {
                    log::warn!("mod menu_button cursor write refused: {error:?}");
                }
            },
        }
    }
    /// `menu_quick_move_v2`: like [`Self::api_menu_quick_move`], but a mod may leave nothing of
    /// `stack`, whose count is then 0. The ask is one transaction: a click no mod took, or whose
    /// changes can't all stand, leaves `entity`, `stack` and what the mods moved elsewhere as
    /// they were.
    pub(in crate::game) fn api_menu_quick_move_v2(
        &mut self,
        pos: [i32; 3],
        entity: &mut crate::containers::ModBlockEntity,
        container_slots: usize,
        slot: usize,
        stack: &mut EngineStack,
        handled: &mut bool,
    ) {
        if !mod_api::__private::has_part_hook(mod_api::HookId::MenuQuickMoveV2) {
            return;
        }
        let (Ok(mut api), Ok(original)) = (entity.try_into_api(), stack.try_into_api()) else {
            return;
        };
        let revision = api.revision();
        let fields = (**entity).clone();
        let queued = entity.take_client_update_fields();
        if let Some(queued) = &queued {
            entity.set_client_update_fields(queued.clone());
        }
        let mut written = false;
        let left = self.commit_or_undo(|game| {
            let mut held = Some(original.clone());
            let mut taken = false;
            game.native_menu_quick_move_v2(
                pos,
                &mut api,
                container_slots,
                slot,
                &mut held,
                &mut taken,
            );
            if !taken {
                return None;
            }
            let left = if held.as_ref() == Some(&original) {
                Ok(Some(stack.clone()))
            } else {
                held.try_into_engine(game.items())
                    .map_err(|_| BlockEntitySnapshotError::InvalidStack)
            };
            let left = finish_block_entity_writeback(
                entity,
                &api,
                revision,
                game.items(),
                "menu_quick_move_v2",
                left,
            );
            written = left.is_ok();
            left.ok()
        });
        match left {
            Some(left) => {
                match left {
                    Some(left) => *stack = left,
                    None => stack.count = 0,
                }
                *handled = true;
            }
            // The commit was refused after the block entity took the mod's changes.
            None if written => {
                let changes = entity.revision().changes().saturating_add(1);
                entity.apply_snapshot(fields, changes);
                drop(entity.take_client_update_fields());
                if let Some(queued) = queued {
                    entity.set_client_update_fields(queued);
                }
            }
            None => {}
        }
    }
    pub(in crate::game) fn api_menu_quick_move(
        &mut self,
        pos: [i32; 3],
        entity: &mut crate::containers::ModBlockEntity,
        container_slots: usize,
        slot: usize,
        stack: &mut EngineStack,
        handled: &mut bool,
    ) {
        if !mod_api::__private::has_part_hook(mod_api::HookId::MenuQuickMove) {
            return;
        }
        let (Ok(mut api), Ok(mut held)) = (entity.try_into_api(), stack.try_into_api()) else {
            return;
        };
        let revision = api.revision();
        let original = held.clone();
        let mut candidate_handled = *handled;
        self.native_menu_quick_move(
            pos,
            &mut api,
            container_slots,
            slot,
            &mut held,
            &mut candidate_handled,
        );
        let held = if held == original {
            Ok(None)
        } else {
            held.try_into_engine(self.items())
                .map(Some)
                .map_err(|_| BlockEntitySnapshotError::InvalidStack)
        };
        if let Ok(held) = finish_block_entity_writeback(
            entity,
            &api,
            revision,
            self.items(),
            "menu_quick_move",
            held,
        ) {
            if let Some(held) = held {
                *stack = held;
            }
            *handled = candidate_handled;
        }
    }
}
impl super::GameLevel<'_> {
    pub(in crate::game) fn api_pre_remove_side_effects(
        &mut self,
        pos: horizon_core::position::BlockPos,
        state: horizon_world::registry::BlockStateId,
        entity: &crate::containers::ModBlockEntity,
        drops: &mut Vec<EngineStack>,
    ) {
        if !mod_api::__private::has_part_hook(mod_api::HookId::PreRemoveSideEffects) {
            return;
        }
        let Ok(api) = entity.try_into_api() else {
            return;
        };
        let mut added = Vec::new();
        self.native_pre_remove_side_effects(pos, state, &api, &mut added);
        drops.extend(added);
    }
}

#[cfg(test)]
#[path = "api_values/stacked_slot_tests.rs"]
mod stacked_slot_tests;

#[cfg(test)]
#[path = "api_values/block_entity_snapshot_tests.rs"]
mod block_entity_snapshot_tests;

#[cfg(test)]
#[path = "api_values/mutable_output_tests.rs"]
mod mutable_output_tests;

#[cfg(test)]
#[path = "api_values/read_stack_tests.rs"]
mod read_stack_tests;

#[cfg(test)]
#[path = "api_values/stack_limit_tests.rs"]
mod stack_limit_tests;

#[cfg(test)]
#[path = "api_values/item_model_snapshot_tests.rs"]
mod item_model_snapshot_tests;

#[cfg(test)]
#[path = "api_values/completion_snapshot_tests.rs"]
mod completion_snapshot_tests;

pub(in crate::game) fn block_entity_declarations()
-> Vec<horizon_mod_package::content::BlockEntityType> {
    mod_api::__private::block_entity_types()
        .iter()
        .map(|decl| decl.try_into_engine(&()).unwrap())
        .collect()
}

#[cfg(test)]
#[path = "api_values/declaration_snapshot_tests.rs"]
mod declaration_snapshot_tests;

#[cfg(test)]
#[path = "api_values/gui_draw_boundary_tests.rs"]
mod gui_draw_boundary_tests;

#[cfg(test)]
#[path = "api_values/placement_snapshot_tests.rs"]
mod placement_snapshot_tests;

#[test]
fn game_rule_int_snapshot_preserves_full_range() {
    for value in [i32::MIN, -1, 0, 256, i32::MAX] {
        assert_eq!(
            horizon_client_core::gamerules::Value::Int(value)
                .try_into_api()
                .unwrap(),
            mod_api::GameRuleValue::Int(value)
        );
    }
}

fn with_rule_schema<T>(f: impl FnOnce(&mod_api::__private::RuleSchema<'_>) -> T) -> T {
    let registry = horizon_client_core::gamerules::rule_registry();
    f(&mod_api::__private::RuleSchema {
        category: &|id| registry.categories().iter().any(|category| category == id),
        position: &|id| registry.position(id),
        rule_count: u32::try_from(registry.available_rules(true).count())
            .expect("vanilla rule count fits u32"),
    })
}
/// Supply the real platform when unit tests bypass executable startup.
#[cfg(test)]
pub(in crate::game) fn install_test_platform() {
    static INSTALLED: std::sync::Once = std::sync::Once::new();
    INSTALLED.call_once(|| {
        let result = horizon_engine_slots::install_platform(horizon_engine_slots::Platform {
            install_packages: mod_platform::__private::install_packages,
            install_registration_data: mod_platform::__private::install_registration_data,
            install_parts: mod_platform::__private::install_parts,
            profiler_is_enabled: mod_platform::__private::profiler::is_enabled,
            profiler_start: mod_platform::__private::profiler::start,
            profiler_stop: mod_platform::__private::profiler::stop,
            profiler_summary: mod_platform::__private::profiler::summary,
            profiler_firefox_profile: mod_platform::__private::profiler::firefox_profile,
            profiler_rotate: mod_platform::__private::profiler::rotate,
            profiler_trace_set: mod_platform::__private::profiler::trace_set,
            profiler_trace_take: mod_platform::__private::profiler::trace_take,
            profiler_set_turn: mod_platform::__private::profiler::set_turn,
        });
        assert!(
            result.is_ok()
                || result == Err(horizon_engine_slots::PlatformRefusal::AlreadyInstalled)
        );
    });
}
pub(in crate::game) fn install_parts(mods: &[mod_api::ModEntry]) -> Result<(), Vec<String>> {
    #[cfg(test)]
    install_test_platform();
    with_rule_schema(|schema| {
        (horizon_engine_slots::platform()
            .map_err(|e| vec![e.to_string()])?
            .install_parts)(mods, schema, super::native_dimensions::valid_shape)
    })
}
#[cfg(test)]
pub(in crate::game) fn register_game_keys(ids: impl IntoIterator<Item = String>) {
    with_rule_schema(|schema| {
        mod_platform::__private::part_tests::register_game_keys(
            ids,
            schema,
            super::native_dimensions::valid_shape,
        )
    });
    mod_api::__private::resolve_effects(
        horizon_client_core::potions::all_effects()
            .map(|def| horizon_client_core::potions::namespaced(def.id)),
        |id| horizon_client_core::potions::effect(id).map(|def| def.index),
    )
    .unwrap();
    if let Some(types) = horizon_client_core::block_entity_types::current() {
        // Registration just replaced the mod snapshot, but the process-wide engine
        // table can still belong to an earlier fixture. Include this fixture's
        // declarations before resolving its requested keys, as content loading does.
        let declared = mod_api::__private::block_entity_types();
        mod_api::__private::resolve_block_entity_types(
            types
                .names()
                .chain(declared.iter().map(|kind| kind.id.as_str())),
            |id| {
                (types.key(id).is_some() || declared.iter().any(|kind| kind.id == id)).then_some(())
            },
        )
        .unwrap();
    }
}

pub(in crate::game) fn game_rule_registry() -> horizon_client_core::gamerules::RuleRegistry {
    let rules: Vec<_> = mod_api::__private::game_rules()
        .iter()
        .map(|rule| rule.try_into_engine(&()).unwrap())
        .collect();
    horizon_client_core::gamerules::RuleRegistry::with_mod_rules(
        &mod_api::__private::game_rule_categories(),
        &rules,
    )
    .expect("validated at registration")
}

#[cfg(test)]
pub(in crate::game) mod damage {
    pub(in crate::game) use horizon_gameplay::api_values::damage::CONVERSIONS;
}
#[path = "api_values/loot_values.rs"]
pub(crate) mod loot_values;
#[cfg(test)]
#[path = "api_values/particle_values.rs"]
mod particle_values;
pub(in crate::game) use horizon_gameplay::api_values::package_snapshot::install_packages;
pub(crate) use horizon_gameplay::api_values::package_snapshot::package_inventory;
pub(crate) use loot_values::{dispatch_loot_condition, dispatch_loot_function};
#[cfg(test)]
#[path = "api_values/small_values.rs"]
mod small_values;

/// `added` over the `components` of the saved block entity `saved`, for Ctrl + pick-block, which
/// applies them as `collectComponents` and leaves them out of the stack's block entity data
/// (`saveCustomOnly`): the hook's values win.
pub(in crate::game) fn merge_components(
    saved: &mut horizon_core::nbt::Tag,
    added: Option<horizon_core::nbt::Compound>,
) {
    use horizon_core::nbt::Tag;
    let Some(added) = added.filter(|added| !added.is_empty()) else {
        return;
    };
    let mut components = match saved.get("components") {
        Some(Tag::Compound(existing)) => existing.clone(),
        _ => Default::default(),
    };
    components.extend(added);
    if let Tag::Compound(saved) = saved {
        saved.insert("components".into(), Tag::Compound(components));
    }
}

/// A loot roll's collected block entity components (`LootPlace::block_entity_components`,
/// `BlockEntity.collectComponents`) with a mod block entity's `added` over them: what
/// `copy_components` with `source` `block_entity` and a block predicate's `components` read.
/// The saved tag that `copy_custom_data` and `copy_name` read is left as it was.
pub(in crate::game) fn add_implicit_components(
    collected: &mut Option<horizon_core::nbt::Tag>,
    added: Option<horizon_core::nbt::Compound>,
) {
    if let (Some(horizon_core::nbt::Tag::Compound(collected)), Some(added)) =
        (collected.as_mut(), added)
    {
        collected.extend(added);
    }
}

#[cfg(test)]
#[path = "api_values/collect_components_tests.rs"]
mod collect_components_tests;
