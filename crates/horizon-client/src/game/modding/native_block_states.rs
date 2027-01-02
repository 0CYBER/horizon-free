//! Block state ids and names, and item tags, for native mods:
//! registry queries with no level, so they answer anywhere a host is given.
use super::Game;
use super::api_values::{TryIntoApi, TryIntoEngine};
use horizon_client::blocks::BlockFacts;
use horizon_client::command::{Reader, args::Registries, block};
use horizon_client::items::{ItemStack, Items};
use horizon_core::position::BlockPos;
use horizon_world::block_collision::BlockCollisionRegistry;
use horizon_world::chunk::BlockState;
use horizon_world::fluid::{FluidKind, FluidState as EngineFluidState};
use horizon_world::level::{
    Behaviours, fluid_drip_particle, fluid_explosion_resistance, fluid_randomly_ticks,
};
use horizon_world::registry::{BlockRegistry, BlockStateId};
use mod_api::{
    BlockClass, BlockEntityTypeKey, BlockKey, BlockLanding, BlockSoundType, BlockStateError,
    BlockStateRange, BlockStateRecord, EffectKey, EnchantmentKey, EntityTypeKey, FluidDefinition,
    FluidKey, FluidState, FluidStateError, FluidTypeProperties, Identifier, ItemKey, MenuKey,
    PathType, PushReaction, StateCollision, StateConstraint, StateMatchError, StateProperty,
    StructureMirror, StructureRotation,
};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

/// Borrowed view over the game's read-only block and fluid tables, shared between `Game`
/// (`Host::block_states`) and level views (`LevelHost::block_states`).
#[derive(Clone, Copy)]
pub(in crate::game) struct BlockTables<'a> {
    pub registry: &'a BlockRegistry,
    pub block_registries: &'a Registries,
    pub facts: &'a BlockFacts,
    pub behaviours: &'a Behaviours,
    pub items: &'a Items,
    /// The published tag service for parts called through this lightweight host.
    pub tag_items: Option<&'a Items>,
    pub motion: &'a horizon_client::motion::MotionResources,
    pub collision: &'a BlockCollisionRegistry,
    pub suffocation: &'a horizon_world::suffocation::SuffocationRegistry,
    pub mob_data: Option<&'a horizon_client::mobs::MobData>,
    pub mob_types: Option<&'a HashMap<String, Arc<horizon_client::mobs::MobType>>>,
    pub stations: &'a horizon_client::stations::StationData,
    pub profession_declarations: Option<&'a [(String, mod_api::ProfessionDefinition)]>,
    pub state_transforms: Option<&'static horizon_world::worldgen::structure::StateTransforms>,
}

impl BlockTables<'_> {
    pub(super) fn fluid_state_definition(&self, fluid: FluidKey) -> Option<FluidDefinition> {
        let id = mod_api::__private::fluid_id(fluid)?;
        let Some(definition) = self.behaviours.fluid_definitions().get(id) else {
            return Some(FluidDefinition::TankOnly);
        };
        let default = super::native_world_read::api_fluid_state(definition.default)?;
        let properties = definition
            .properties
            .iter()
            .map(|(name, values)| StateProperty::new(name.clone(), values.clone()))
            .collect();
        Some(FluidDefinition::World {
            default,
            properties,
        })
    }

    pub(super) fn fluid_type_properties(&self, fluid: FluidKey) -> Option<FluidTypeProperties> {
        let id = mod_api::__private::fluid_id(fluid)?;
        let behaviours = self.behaviours;
        let block = behaviours
            .fluid_definitions()
            .get(id)
            .map(|definition| self.facts.get(behaviours.legacy_block(definition.default)));
        let description_id = match &block {
            Some(block) => description_id("block", &block.name)?,
            None => description_id("fluid_type", id)?,
        };
        let kind = FluidKind::from_name(id);
        let water = kind.is_some_and(|kind| kind.same_family(FluidKind::Water));
        let lava = kind.is_some_and(|kind| kind.same_family(FluidKind::Lava));
        let light_level = if lava {
            15
        } else if let Some(FluidKind::Mod(m) | FluidKind::ModFlowing(m)) = kind {
            horizon_client::mod_content::fluid_look(&m.get().id).map_or(0, |look| look.light_level)
        } else {
            horizon_client::mod_content::fluid_look(id).map_or(0, |look| look.light_level)
        };
        let rules = kind.and_then(FluidKind::entity_rules);
        Some(FluidTypeProperties {
            description_id,
            light_level,
            fall_distance_modifier: match (water, lava) {
                (true, _) => 0.0,
                (_, true) => 0.5,
                _ => rules.map_or(1.0, |r| r.fall_distance_modifier),
            },
            can_push_entity: water || lava || rules.is_some_and(|r| r.can_push_entity),
            can_swim: water || rules.is_some_and(|r| r.can_swim),
            can_drown: water || rules.is_some_and(|r| r.can_drown),
            can_extinguish: water || rules.is_some_and(|r| r.can_extinguish),
            can_hydrate: water,
            supports_boating: water,
            explosion_resistance: kind.map_or(0.0, fluid_explosion_resistance),
            randomly_ticks: kind.is_some_and(fluid_randomly_ticks),
            drip_particle: kind.and_then(fluid_drip_particle).map(str::to_owned),
        })
    }

    pub(super) fn fluid_legacy_block(&self, state: FluidState) -> Option<mod_api::BlockStateId> {
        let kind = super::native_world_read::engine_fluid_kind(state.fluid)?;
        let engine = EngineFluidState::new(kind, state.amount, state.falling);
        let consistent = match kind {
            FluidKind::Empty => state.amount == 0,
            _ if engine.is_source() => state.amount == 8,
            _ => (1..=8).contains(&state.amount),
        };
        consistent.then(|| mod_api::BlockStateId(self.behaviours.legacy_block(engine).0))
    }

    pub(super) fn fluid_state_validate(
        &self,
        fluid: FluidKey,
        constraints: &[StateConstraint],
    ) -> Result<(), FluidStateError> {
        let definition = mod_api::__private::fluid_id(fluid)
            .and_then(|id| self.behaviours.fluid_definitions().get(id))
            .ok_or(FluidStateError::NoWorldState)?;
        for (index, constraint) in constraints.iter().enumerate() {
            if constraints[..index]
                .iter()
                .any(|previous| previous.name == constraint.name)
            {
                return Err(FluidStateError::Duplicate(index as u32));
            }
            match_state_properties(
                &definition.properties,
                true,
                |_, _| true,
                std::slice::from_ref(constraint),
            )
            .map_err(|error| match error {
                StateMatchError::UnknownProperty(_) => {
                    FluidStateError::UnknownProperty(index as u32)
                }
                StateMatchError::InvalidValue(_) => FluidStateError::InvalidValue(index as u32),
                _ => unreachable!("StateMatchError: unhandled variant"),
            })?;
        }
        Ok(())
    }

    pub(super) fn block_state_replaceable(&self, state: BlockStateId) -> Option<bool> {
        self.registry.state(state)?;
        Some(self.facts.get(state).replaceable)
    }

    pub(super) fn block_state_destroy_speed(&self, state: BlockStateId) -> Option<f32> {
        self.registry.state(state)?;
        Some(self.facts.get(state).hardness)
    }

    pub(super) fn block_state_explosion_resistance(&self, state: BlockStateId) -> Option<f32> {
        self.registry.state(state)?;
        Some(self.facts.get(state).explosion_resistance)
    }

    pub(super) fn block_state_sound(&self, state: BlockStateId) -> Option<BlockSoundType> {
        self.registry.state(state)?;
        Some(horizon_client::block_sounds::own(
            &self.facts.get(state).sounds,
        ))
    }

    pub(super) fn block_state_has_block_entity(&self, state: BlockStateId) -> Option<bool> {
        self.registry.state(state)?;
        Some(self.facts.get(state).block_entity)
    }

    pub(super) fn block_state_block_entity_type(&self, state: BlockStateId) -> Option<String> {
        let name = &self.registry.state(state)?.name;
        if let Some(declared) = horizon_client::block_entity_types::type_for(name) {
            return Some(declared.to_owned());
        }
        let entity = crate::containers::BlockEntity::for_block(name)?;
        let kind = crate::save::block_entity_id(&entity, name);
        (!kind.is_empty()).then(|| kind.to_owned())
    }

    pub(super) fn block_state_map_color(&self, state: BlockStateId) -> Option<u8> {
        self.registry.state(state)?;
        Some(self.facts.get(state).map_color)
    }

    pub(super) fn block_states_of(&self, block: BlockKey) -> Option<BlockStateRange> {
        mod_api::__private::block_state_range(block).ok()
    }

    pub(super) fn block_state_definition(&self, block: BlockKey) -> Option<Vec<StateProperty>> {
        let default = super::api_values::default_state(block)?;
        let state = self.registry.state(default)?;
        let properties = self.block_registries.blocks.get(&state.name)?;
        Some(
            properties
                .iter()
                .map(|(name, values)| StateProperty::new(name.clone(), values.clone()))
                .collect(),
        )
    }

    pub(super) fn block_state_matches(
        &self,
        state: BlockStateId,
        block: BlockKey,
        constraints: &[StateConstraint],
    ) -> Option<Result<bool, StateMatchError>> {
        let default = super::api_values::default_state(block)?;
        let target = self.registry.state(default)?;
        let state = self.registry.state(state)?;
        let definition = self.block_registries.blocks.get(&target.name)?;
        Some(match_state_properties(
            definition,
            state.name == target.name,
            |name, value| {
                state
                    .properties
                    .get(name)
                    .is_some_and(|actual| actual == value)
            },
            constraints,
        ))
    }

    pub(super) fn block_state_light_emission(&self, state: BlockStateId) -> Option<u8> {
        self.registry.state(state)?;
        Some(self.facts.get(state).emission)
    }

    pub(super) fn block_state_friction(&self, state: BlockStateId) -> Option<f32> {
        self.registry.state(state)?;
        Some(self.facts.get(state).friction)
    }

    pub(super) fn block_state_collision(&self, state: BlockStateId) -> Option<StateCollision> {
        self.registry.state(state)?;
        let Some(shape) = self.collision.empty_context_shape(state).ok()? else {
            return Some(StateCollision::Positional);
        };
        let boxes = super::native_block_state_reads::voxel_shape_boxes(&shape);
        Some(if self.collision.has_context_rule(state) {
            StateCollision::Contextual(boxes)
        } else {
            StateCollision::Fixed(boxes)
        })
    }

    pub(super) fn block_state_landing(&self, state: BlockStateId) -> Option<BlockLanding> {
        self.registry.state(state)?;
        let coefficients = self.motion.blocks.get(state).ok()?.coefficients;
        Some(BlockLanding::new(
            coefficients.bounce_restitution,
            coefficients.fall_distance_reduction,
        ))
    }

    pub(super) fn block_state_path_type(&self, state: BlockStateId) -> Option<PathType> {
        self.registry.state(state)?;
        Some(self.mob_data?.path_type(state))
    }

    pub(super) fn block_state_speed_factor(&self, state: BlockStateId) -> Option<f32> {
        self.registry.state(state)?;
        Some(
            self.motion
                .blocks
                .get(state)
                .ok()?
                .coefficients
                .speed_factor,
        )
    }

    pub(super) fn block_state_jump_factor(&self, state: BlockStateId) -> Option<f32> {
        self.registry.state(state)?;
        Some(self.motion.blocks.get(state).ok()?.coefficients.jump_factor)
    }

    pub(super) fn block_state_solid_render(&self, state: BlockStateId) -> Option<bool> {
        self.registry.state(state)?;
        Some(self.facts.get(state).solid_render)
    }

    pub(super) fn block_state_propagates_skylight_down(&self, state: BlockStateId) -> Option<bool> {
        self.registry.state(state)?;
        Some(self.facts.get(state).skylight_down)
    }

    pub(super) fn block_state_is_air(&self, state: BlockStateId) -> Option<bool> {
        self.registry.state(state)?;
        Some(self.behaviours.is_air(state))
    }

    pub(super) fn block_state_is_bonemealable(&self, state: BlockStateId) -> Option<bool> {
        self.registry.state(state)?;
        Some(
            self.behaviours
                .data(state)
                .implements(horizon_world::level::classes::Interface::Bonemealable),
        )
    }

    pub(super) fn block_state_is_fire(&self, state: BlockStateId) -> Option<bool> {
        self.registry.state(state)?;
        let name = &self.facts.get(state).name;
        Some(self.items.block_in_tag("minecraft:fire", name))
    }

    pub(super) fn block_state_is_redstone_conductor(&self, state: BlockStateId) -> Option<bool> {
        self.registry.state(state)?;
        Some(
            self.behaviours.facts(state).flags & horizon_world::level::data::state_flags::CONDUCTOR
                != 0,
        )
    }

    pub(super) fn block_state_requires_correct_tool(&self, state: BlockStateId) -> Option<bool> {
        self.registry.state(state)?;
        Some(self.facts.get(state).requires_tool)
    }

    pub(super) fn block_state_correct_tool_for_drops(
        &self,
        state: BlockStateId,
        stack: &ItemStack,
    ) -> Option<bool> {
        self.registry.state(state)?;
        let name = &self.facts.get(state).name;
        Some(self.items.correct_for_drops(Some(stack), name))
    }

    pub(super) fn block_state_poi_type(&self, state: BlockStateId) -> Option<Identifier> {
        let state = self.registry.state(state)?;
        let table = &self.stations.professions;
        if let Some(id) = table.pois.classify(state).and_then(|k| table.pois.name(k)) {
            return Identifier::parse(id).ok();
        }
        // A remote join never stages `world_tables`, so `stations` is the
        // vanilla startup snapshot and its POI snapshot holds no custom
        // profession workstations (those are compiled in by
        // `prepare_professions` for a local world). The declarations the
        // remote join already collected (`client_professions`) name the same
        // workstations, so read them directly when they are initialized;
        // never initialize them here, or an early read would cache an empty
        // collection ahead of mod registration. Vanilla and
        // `extend_poi_types` states already answered above, so this only
        // fills the custom-workstation gap.
        let declarations = self.profession_declarations?;
        declarations
            .iter()
            .flat_map(|(_, definition)| &definition.workstations)
            .find_map(|workstation| {
                (workstation.block.to_string() == state.name
                    && workstation
                        .properties
                        .iter()
                        .all(|(key, value)| state.properties.get(key) == Some(value)))
                .then(|| workstation.poi.0.clone())
            })
    }

    pub(super) fn block_state_push_reaction(&self, state: BlockStateId) -> Option<PushReaction> {
        if Game::piston_push_reaction_active() {
            return None;
        }
        self.registry.state(state)?;
        Some(match self.behaviours.piston_reaction(state) {
            horizon_world::level::PushReaction::PushPull => PushReaction::PushPull,
            horizon_world::level::PushReaction::Push => PushReaction::Push,
            horizon_world::level::PushReaction::Popped => PushReaction::Popped,
            horizon_world::level::PushReaction::Immoveable => PushReaction::Immoveable,
            horizon_world::level::PushReaction::IgnoreEntity => PushReaction::IgnoreEntity,
        })
    }

    pub(super) fn block_state_rotated(
        &self,
        state: BlockStateId,
        pos: [i32; 3],
        rotation: StructureRotation,
    ) -> Option<BlockStateId> {
        self.registry.state(state)?;
        let rotation = super::native_structures::engine_rotation(rotation)?;
        Some(self.state_transforms?.rotate_at(state, pos, rotation))
    }

    pub(super) fn block_state_mirrored(
        &self,
        state: BlockStateId,
        pos: [i32; 3],
        mirror: StructureMirror,
    ) -> Option<BlockStateId> {
        self.registry.state(state)?;
        let mirror = super::native_structures::engine_mirror(mirror)?;
        Some(self.state_transforms?.mirror_at(state, pos, mirror))
    }

    pub(super) fn block_state_light_dampening(&self, state: BlockStateId) -> Option<u8> {
        self.registry.state(state)?;
        Some(self.facts.get(state).dampening)
    }

    pub(super) fn block_state_is_suffocating(&self, state: BlockStateId) -> Option<bool> {
        self.registry.state(state)?;
        self.suffocation.constant(state)
    }

    pub(super) fn block_state_is_valid_spawn(
        &self,
        state: BlockStateId,
        entity_type: &str,
    ) -> Option<bool> {
        self.registry.state(state)?;
        let species = horizon_client::mobs::spawn_rules::species_of_vanilla_id(entity_type)
            .or_else(|| self.mob_types?.get(entity_type).map(|t| t.species))?;
        Some(horizon_client::mobs::spawn_rules::is_valid_spawn_on(
            species,
            self.facts,
            self.mob_data?,
            state,
        ))
    }

    pub(super) fn block_state_block_class(
        &self,
        state: BlockStateId,
        class: BlockClass,
    ) -> Option<bool> {
        self.registry.state(state)?;
        Some(super::native_block_state_reads::block_matches_class(
            self.behaviours.data(state),
            class,
        ))
    }

    pub(super) fn block_state_enchant_power_bonus(&self, state: BlockStateId) -> Option<f32> {
        self.registry.state(state)?;
        if Game::enchant_power_bonus_active() {
            return None;
        }
        let own = self
            .items
            .default_enchant_power(&self.facts.get(state).name);
        if !super::api_values::block_state::block_listens(mod_api::HookId::EnchantPowerBonus, state)
        {
            return Some(own);
        }
        let mut power = own;
        let origin = BlockPos::new(0, 0, 0);
        Game::dispatch_enchant_power_bonus_with_host(self, state, origin, origin, &mut power);
        Some(power)
    }
}

super::native_tags::impl_tags!(BlockTables<'_>, tables, tables.tag_items);

impl mod_api::Host for BlockTables<'_> {
    fn backend(&self) -> Option<mod_api::BackendRef<'_>> {
        use mod_api::__private::game::BackendRefOf;
        Some(mod_api::BackendRef::of(self))
    }
}
impl mod_api::prelude::TagsHost for BlockTables<'_> {
    fn tags(&self) -> &dyn mod_api::Tags {
        self
    }
}
mod_api::impl_host_areas!(BlockTables<'_>, except(tags));
impl mod_api::Backend for BlockTables<'_> {}
mod_api::impl_backend_areas!(BlockTables<'_>, except(block_states));

impl mod_api::prelude::BlockStatesBackend for BlockTables<'_> {
    fn block_metadata_name(&self, block: BlockKey) -> Result<&str, BlockStateError> {
        mod_api::__private::check_access(
            "block_metadata_name",
            mod_api::__private::LoadAccess::Metadata,
        );
        mod_api::BlockMetadata::name(
            super::native_worldgen::WorkerResources::definitions(self.registry)?,
            block,
        )
    }
    fn block_metadata_property(
        &self,
        state: BlockStateRecord,
        name: &str,
    ) -> Result<Option<&str>, BlockStateError> {
        mod_api::__private::check_access(
            "block_metadata_property",
            mod_api::__private::LoadAccess::Metadata,
        );
        mod_api::BlockMetadata::property(
            super::native_worldgen::WorkerResources::definitions(self.registry)?,
            state,
            name,
        )
    }
    fn block_metadata_visit_properties(
        &self,
        state: BlockStateRecord,
        visit: &mut dyn FnMut(&str, &str),
    ) -> Result<(), BlockStateError> {
        mod_api::__private::check_access(
            "block_metadata_visit_properties",
            mod_api::__private::LoadAccess::Metadata,
        );
        mod_api::BlockMetadata::visit_properties(
            super::native_worldgen::WorkerResources::definitions(self.registry)?,
            state,
            visit,
        )
    }
    fn block_metadata_with(
        &self,
        state: BlockStateRecord,
        name: &str,
        value: &str,
    ) -> Result<BlockStateRecord, BlockStateError> {
        mod_api::__private::check_access(
            "block_metadata_with",
            mod_api::__private::LoadAccess::Metadata,
        );
        mod_api::BlockMetadata::with(
            super::native_worldgen::WorkerResources::definitions(self.registry)?,
            state,
            name,
            value,
        )
    }
    fn block_metadata_of(
        &self,
        block: BlockKey,
        properties: &[StateConstraint],
    ) -> Result<BlockStateRecord, BlockStateError> {
        mod_api::__private::check_access(
            "block_metadata_of",
            mod_api::__private::LoadAccess::Metadata,
        );
        mod_api::BlockMetadata::of(
            super::native_worldgen::WorkerResources::definitions(self.registry)?,
            block,
            properties,
        )
    }
    fn block_state_replaceable(&self, state: mod_api::BlockState) -> Option<bool> {
        mod_api::__private::check_access(
            "block_state_replaceable",
            mod_api::__private::LoadAccess::Metadata,
        );
        self.block_state_replaceable(state.try_into_engine(&()).ok()?)
    }
    fn block_state_destroy_speed(&self, state: mod_api::BlockState) -> Option<f32> {
        mod_api::__private::check_access(
            "block_state_destroy_speed",
            mod_api::__private::LoadAccess::Metadata,
        );
        self.block_state_destroy_speed(state.try_into_engine(&()).ok()?)
    }
    fn block_state_explosion_resistance(&self, state: mod_api::BlockState) -> Option<f32> {
        mod_api::__private::check_access(
            "block_state_explosion_resistance",
            mod_api::__private::LoadAccess::Metadata,
        );
        self.block_state_explosion_resistance(state.try_into_engine(&()).ok()?)
    }
    fn block_state_sound(&self, state: mod_api::BlockState) -> Option<BlockSoundType> {
        mod_api::__private::check_access(
            "block_state_sound",
            mod_api::__private::LoadAccess::Metadata,
        );
        self.block_state_sound(state.try_into_engine(&()).ok()?)
    }
    fn block_state_has_block_entity(&self, state: mod_api::BlockState) -> Option<bool> {
        mod_api::__private::check_access(
            "block_state_has_block_entity",
            mod_api::__private::LoadAccess::Metadata,
        );
        self.block_state_has_block_entity(state.try_into_engine(&()).ok()?)
    }
    fn block_state_block_entity_type(&self, state: mod_api::BlockState) -> Option<String> {
        mod_api::__private::check_access(
            "block_state_block_entity_type",
            mod_api::__private::LoadAccess::Metadata,
        );
        self.block_state_block_entity_type(state.try_into_engine(&()).ok()?)
    }
    fn block_state_map_color(&self, state: mod_api::BlockState) -> Option<u8> {
        mod_api::__private::check_access(
            "block_state_map_color",
            mod_api::__private::LoadAccess::Metadata,
        );
        self.block_state_map_color(state.try_into_engine(&()).ok()?)
    }
    fn block_state_map_color_rgba(&self, packed: u8) -> Option<[u8; 4]> {
        mod_api::__private::check_access(
            "block_state_map_color_rgba",
            mod_api::__private::LoadAccess::Metadata,
        );
        Some(horizon_client::blocks::map_color_rgba(packed))
    }
    fn block_states_of(&self, block: BlockKey) -> Option<BlockStateRange> {
        mod_api::__private::check_access(
            "block_states_of",
            mod_api::__private::LoadAccess::Metadata,
        );
        self.block_states_of(block)
    }
    fn block_state_definition(&self, block: BlockKey) -> Option<Vec<StateProperty>> {
        mod_api::__private::check_access(
            "block_state_definition",
            mod_api::__private::LoadAccess::Metadata,
        );
        self.block_state_definition(block)
    }
    fn block_state_matches(
        &self,
        state: mod_api::BlockState,
        block: BlockKey,
        constraints: &[StateConstraint],
    ) -> Option<Result<bool, StateMatchError>> {
        mod_api::__private::check_access(
            "block_state_matches",
            mod_api::__private::LoadAccess::Metadata,
        );
        self.block_state_matches(state.try_into_engine(&()).ok()?, block, constraints)
    }
    fn fluid_state_definition(&self, fluid: FluidKey) -> Option<FluidDefinition> {
        mod_api::__private::check_access(
            "fluid_state_definition",
            mod_api::__private::LoadAccess::Metadata,
        );
        self.fluid_state_definition(fluid)
    }
    fn fluid_type_properties(&self, fluid: FluidKey) -> Option<FluidTypeProperties> {
        mod_api::__private::check_access(
            "fluid_type_properties",
            mod_api::__private::LoadAccess::Metadata,
        );
        self.fluid_type_properties(fluid)
    }
    fn fluid_legacy_block(&self, state: FluidState) -> Option<mod_api::BlockStateId> {
        mod_api::__private::check_access(
            "fluid_legacy_block",
            mod_api::__private::LoadAccess::Metadata,
        );
        self.fluid_legacy_block(state)
    }
    fn fluid_state_validate(
        &self,
        fluid: FluidKey,
        constraints: &[StateConstraint],
    ) -> Result<(), FluidStateError> {
        mod_api::__private::check_access(
            "fluid_state_validate",
            mod_api::__private::LoadAccess::Metadata,
        );
        self.fluid_state_validate(fluid, constraints)
    }
    fn block_state_light_emission(&self, state: mod_api::BlockState) -> Option<u8> {
        mod_api::__private::check_access(
            "block_state_light_emission",
            mod_api::__private::LoadAccess::Metadata,
        );
        self.block_state_light_emission(state.try_into_engine(&()).ok()?)
    }
    fn block_state_friction(&self, state: mod_api::BlockState) -> Option<f32> {
        mod_api::__private::check_access(
            "block_state_friction",
            mod_api::__private::LoadAccess::Metadata,
        );
        self.block_state_friction(state.try_into_engine(&()).ok()?)
    }
    fn block_state_collision(&self, state: mod_api::BlockState) -> Option<StateCollision> {
        mod_api::__private::check_access(
            "block_state_collision",
            mod_api::__private::LoadAccess::Metadata,
        );
        self.block_state_collision(state.try_into_engine(&()).ok()?)
    }
    fn block_state_landing(&self, state: mod_api::BlockState) -> Option<BlockLanding> {
        mod_api::__private::check_access(
            "block_state_landing",
            mod_api::__private::LoadAccess::Metadata,
        );
        self.block_state_landing(state.try_into_engine(&()).ok()?)
    }
    fn block_state_path_type(&self, state: mod_api::BlockState) -> Option<PathType> {
        mod_api::__private::check_access(
            "block_state_path_type",
            mod_api::__private::LoadAccess::Metadata,
        );
        self.block_state_path_type(state.try_into_engine(&()).ok()?)
    }
    fn block_state_speed_factor(&self, state: mod_api::BlockState) -> Option<f32> {
        mod_api::__private::check_access(
            "block_state_speed_factor",
            mod_api::__private::LoadAccess::Metadata,
        );
        self.block_state_speed_factor(state.try_into_engine(&()).ok()?)
    }
    fn block_state_jump_factor(&self, state: mod_api::BlockState) -> Option<f32> {
        mod_api::__private::check_access(
            "block_state_jump_factor",
            mod_api::__private::LoadAccess::Metadata,
        );
        self.block_state_jump_factor(state.try_into_engine(&()).ok()?)
    }
    fn block_state_solid_render(&self, state: mod_api::BlockState) -> Option<bool> {
        mod_api::__private::check_access(
            "block_state_solid_render",
            mod_api::__private::LoadAccess::Metadata,
        );
        self.block_state_solid_render(state.try_into_engine(&()).ok()?)
    }
    fn block_state_propagates_skylight_down(&self, state: mod_api::BlockState) -> Option<bool> {
        mod_api::__private::check_access(
            "block_state_propagates_skylight_down",
            mod_api::__private::LoadAccess::Metadata,
        );
        self.block_state_propagates_skylight_down(state.try_into_engine(&()).ok()?)
    }
    fn block_state_is_air(&self, state: mod_api::BlockState) -> Option<bool> {
        mod_api::__private::check_access(
            "block_state_is_air",
            mod_api::__private::LoadAccess::Metadata,
        );
        self.block_state_is_air(state.try_into_engine(&()).ok()?)
    }
    fn block_state_is_bonemealable(&self, state: mod_api::BlockState) -> Option<bool> {
        mod_api::__private::check_access(
            "block_state_is_bonemealable",
            mod_api::__private::LoadAccess::Metadata,
        );
        self.block_state_is_bonemealable(state.try_into_engine(&()).ok()?)
    }
    fn block_state_is_fire(&self, state: mod_api::BlockState) -> Option<bool> {
        mod_api::__private::check_access(
            "block_state_is_fire",
            mod_api::__private::LoadAccess::Metadata,
        );
        self.block_state_is_fire(state.try_into_engine(&()).ok()?)
    }
    fn block_state_is_redstone_conductor(&self, state: mod_api::BlockState) -> Option<bool> {
        mod_api::__private::check_access(
            "block_state_is_redstone_conductor",
            mod_api::__private::LoadAccess::Metadata,
        );
        self.block_state_is_redstone_conductor(state.try_into_engine(&()).ok()?)
    }
    fn block_state_requires_correct_tool(&self, state: mod_api::BlockState) -> Option<bool> {
        mod_api::__private::check_access(
            "block_state_requires_correct_tool",
            mod_api::__private::LoadAccess::Metadata,
        );
        self.block_state_requires_correct_tool(state.try_into_engine(&()).ok()?)
    }
    fn block_state_correct_tool_for_drops(
        &self,
        state: mod_api::BlockState,
        stack: &mod_api::ItemStack,
    ) -> Option<bool> {
        mod_api::__private::check_access(
            "block_state_correct_tool_for_drops",
            mod_api::__private::LoadAccess::Metadata,
        );
        let state = state.try_into_engine(&()).ok()?;
        let stack = stack.try_into_engine(self.items).ok()?;
        self.block_state_correct_tool_for_drops(state, &stack)
    }
    fn block_state_poi_type(&self, state: mod_api::BlockState) -> Option<Identifier> {
        mod_api::__private::check_access(
            "block_state_poi_type",
            mod_api::__private::LoadAccess::Metadata,
        );
        self.block_state_poi_type(state.try_into_engine(&()).ok()?)
    }
    fn block_state_push_reaction(&self, state: mod_api::BlockState) -> Option<PushReaction> {
        mod_api::__private::check_access(
            "block_state_push_reaction",
            mod_api::__private::LoadAccess::Metadata,
        );
        self.block_state_push_reaction(state.try_into_engine(&()).ok()?)
    }
    fn block_state_enchant_power_bonus(&self, state: mod_api::BlockState) -> Option<f32> {
        mod_api::__private::check_access(
            "block_state_enchant_power_bonus",
            mod_api::__private::LoadAccess::Metadata,
        );
        self.block_state_enchant_power_bonus(state.try_into_engine(&()).ok()?)
    }
    fn block_state_rotated(
        &self,
        state: mod_api::BlockState,
        pos: [i32; 3],
        rotation: StructureRotation,
    ) -> Option<mod_api::BlockState> {
        mod_api::__private::check_access(
            "block_state_rotated",
            mod_api::__private::LoadAccess::Metadata,
        );
        self.block_state_rotated(state.try_into_engine(&()).ok()?, pos, rotation)?
            .try_into_api()
            .ok()
    }
    fn block_state_mirrored(
        &self,
        state: mod_api::BlockState,
        pos: [i32; 3],
        mirror: StructureMirror,
    ) -> Option<mod_api::BlockState> {
        mod_api::__private::check_access(
            "block_state_mirrored",
            mod_api::__private::LoadAccess::Metadata,
        );
        self.block_state_mirrored(state.try_into_engine(&()).ok()?, pos, mirror)?
            .try_into_api()
            .ok()
    }
    fn block_state_light_dampening(&self, state: mod_api::BlockState) -> Option<u8> {
        mod_api::__private::check_access(
            "block_state_light_dampening",
            mod_api::__private::LoadAccess::Metadata,
        );
        self.block_state_light_dampening(state.try_into_engine(&()).ok()?)
    }
    fn block_state_is_suffocating(&self, state: mod_api::BlockState) -> Option<bool> {
        mod_api::__private::check_access(
            "block_state_is_suffocating",
            mod_api::__private::LoadAccess::Metadata,
        );
        self.block_state_is_suffocating(state.try_into_engine(&()).ok()?)
    }
    fn block_state_is_valid_spawn(
        &self,
        state: mod_api::BlockState,
        entity_type: &str,
    ) -> Option<bool> {
        mod_api::__private::check_access(
            "block_state_is_valid_spawn",
            mod_api::__private::LoadAccess::Metadata,
        );
        self.block_state_is_valid_spawn(state.try_into_engine(&()).ok()?, entity_type)
    }
    fn block_state_block_class(
        &self,
        state: mod_api::BlockState,
        class: BlockClass,
    ) -> Option<bool> {
        mod_api::__private::check_access(
            "block_state_block_class",
            mod_api::__private::LoadAccess::Metadata,
        );
        self.block_state_block_class(state.try_into_engine(&()).ok()?, class)
    }
}

impl Game<'_> {
    pub(in crate::game) fn block_tables(&self) -> BlockTables<'_> {
        BlockTables {
            registry: &self.pack.assets.registry,
            block_registries: &self.pack.block_registries,
            facts: self.res.facts(),
            behaviours: self.res.behaviours(),
            items: self.items(),
            tag_items: self.native_tag_items(),
            motion: self.motion,
            collision: self.collision,
            suffocation: self.mob_suffocation(),
            mob_data: self.res.rest.get().map(|rest| &rest.mob_data),
            mob_types: self.res.rest.get().map(|rest| &rest.mob_types),
            stations: self.stations(),
            profession_declarations: self.mods.profession_declarations.get().map(Vec::as_slice),
            state_transforms: self.state_transforms(),
        }
    }

    /// The exported definition of a world fluid, or a tank-only identity.
    pub(super) fn fluid_state_definition(&self, fluid: FluidKey) -> Option<FluidDefinition> {
        self.block_tables().fluid_state_definition(fluid)
    }

    /// A registered fluid's type properties: its block's light and name for a world fluid,
    /// vanilla's `FluidTags.WATER` and `FluidTags.LAVA` behaviours by its family. None for a
    /// key the registry doesn't hold.
    pub(super) fn fluid_type_properties(&self, fluid: FluidKey) -> Option<FluidTypeProperties> {
        self.block_tables().fluid_type_properties(fluid)
    }

    /// `FluidState.createLegacyBlock` for `state`, through the one table the engine converts
    /// fluid states with. None for a state no fluid can be in: no world form, an amount above
    /// 8, a zero amount for anything but the empty fluid, or a source that isn't full.
    pub(super) fn fluid_legacy_block(&self, state: FluidState) -> Option<mod_api::BlockStateId> {
        self.block_tables().fluid_legacy_block(state)
    }

    /// Validate fluid constraints against the exported property definition.
    pub(super) fn fluid_state_validate(
        &self,
        fluid: FluidKey,
        constraints: &[StateConstraint],
    ) -> Result<(), FluidStateError> {
        self.block_tables().fluid_state_validate(fluid, constraints)
    }
    /// Resolve a registered fluid identifier.
    pub(super) fn fluid_key(&self, id: &str) -> Option<FluidKey> {
        mod_api::__private::fluid_key(id)
    }
    /// The canonical block id retained by the load-owned registration slot. An invalid slot
    /// is a boundary error, including when a wasm guest supplies it.
    pub(super) fn block_key_id(&self, key: BlockKey) -> String {
        mod_api::__private::block_key_id(key)
            .expect("invalid block key slot")
            .to_owned()
    }
    /// The canonical item id retained by the load-owned registration slot.
    pub(super) fn item_key_id(&self, key: ItemKey) -> String {
        mod_api::__private::item_key_id(key)
            .expect("invalid item key slot")
            .to_owned()
    }
    /// The canonical effect id retained by the load-owned registration slot.
    pub(super) fn effect_key_id(&self, key: EffectKey) -> String {
        mod_api::__private::effect_key_id(key)
            .expect("invalid effect key slot")
            .to_owned()
    }

    /// The canonical fluid id retained by the completed registry.
    pub(super) fn fluid_key_id(&self, key: FluidKey) -> String {
        mod_api::__private::fluid_id(key)
            .expect("invalid fluid key slot")
            .to_owned()
    }
    /// The key of a block in the completed registry.
    pub(super) fn block_key(&self, id: &str) -> Option<BlockKey> {
        mod_api::__private::block_key(id)
    }
    /// The key of an effect in the completed registry.
    pub(super) fn effect_key(&self, id: &str) -> Option<EffectKey> {
        mod_api::__private::effect_key(id)
    }
    /// The canonical block entity type id retained by the load-owned slot.
    pub(super) fn block_entity_type_key_id(&self, key: BlockEntityTypeKey) -> String {
        mod_api::__private::block_entity_type_name(key)
            .expect("invalid block entity type key slot")
            .to_owned()
    }
    /// Every block key in registry order, mod blocks after vanilla's.
    pub(super) fn block_keys(&self) -> Vec<BlockKey> {
        mod_api::__private::block_keys()
    }
    /// Every item key in registry order, mod items after vanilla's.
    pub(super) fn item_keys(&self) -> Vec<ItemKey> {
        mod_api::__private::item_keys()
    }
    /// The id of every item key, in registry order (`item_keys`); an id the registry cannot
    /// spell back is left out.
    pub(in crate::game) fn item_ids(&self) -> Vec<mod_api::Identifier> {
        self.item_keys()
            .into_iter()
            .filter_map(|key| mod_api::Identifier::parse(&self.item_key_id(key)).ok())
            .collect()
    }
    /// Every entity-type key in registry order.
    pub(super) fn entity_type_keys(&self) -> Vec<EntityTypeKey> {
        mod_api::__private::entity_type_keys()
    }
    /// Every menu-type key in registry order.
    pub(super) fn menu_keys(&self) -> Vec<MenuKey> {
        mod_api::__private::menu_keys()
    }
    /// Every enchantment key in registry order.
    pub(super) fn enchantment_keys(&self) -> Vec<EnchantmentKey> {
        mod_api::__private::enchantment_keys()
    }
    /// The canonical entity type id retained by the load-owned slot.
    pub(super) fn entity_type_key_id(&self, key: EntityTypeKey) -> String {
        mod_api::__private::entity_type_key_id(key).expect("invalid entity type key slot")
    }
    /// The canonical menu type id retained by the load-owned slot.
    pub(super) fn menu_key_id(&self, key: MenuKey) -> String {
        mod_api::__private::menu_key_id(key).expect("invalid menu key slot")
    }
    /// The canonical enchantment id retained by the load-owned slot.
    pub(super) fn enchantment_key_id(&self, key: EnchantmentKey) -> String {
        mod_api::__private::enchantment_key_id(key).expect("invalid enchantment key slot")
    }

    /// The state `name` names, read as `/setblock` reads a block
    /// (`BlockStateParser.parseForBlock`): `minecraft:oak_stairs[facing=east]`,
    /// `stone` for `minecraft:stone`, the properties left out at their
    /// default. Its id is vanilla's `Block.getId`. None for an unknown block,
    /// a property it doesn't have or a value it can't take, or block NBT
    /// (`{...}`); and, as `/setblock`'s argument, for anything after the
    /// block.
    pub(super) fn block_state_id(&self, name: &str) -> Option<BlockStateId> {
        parse(
            &self.pack.block_registries,
            &self.pack.assets.registry,
            name,
        )
    }
    /// The state `state` as `/setblock` takes it back
    /// (`BlockStateParser.serialize`): its block, then each property in
    /// name order, `minecraft:oak_stairs[facing=east,half=bottom,...]`, or
    /// the block alone for one with no properties. None for an id no state
    /// has (`Block.stateById` gives air for one).
    pub(super) fn block_state_string(&self, state: BlockStateId) -> Option<String> {
        self.pack.assets.registry.state(state).map(serialize)
    }
    /// The NBT a state is saved as (`NbtUtils.writeBlockState`): `Name`, and `Properties`
    /// for a state with properties. None for an id no state has.
    pub(super) fn block_state_nbt(
        &self,
        state: BlockStateId,
    ) -> Option<horizon_core::nbt::Compound> {
        use horizon_core::nbt::Tag;
        let state = self.pack.assets.registry.state(state)?;
        let mut nbt = horizon_core::nbt::Compound::new();
        nbt.insert("Name".into(), Tag::String(state.name.as_str().into()));
        if !state.properties.is_empty() {
            nbt.insert(
                "Properties".into(),
                Tag::Compound(
                    state
                        .properties
                        .iter()
                        .map(|(key, value)| {
                            (key.as_str().into(), Tag::String(value.as_str().into()))
                        })
                        .collect(),
                ),
            );
        }
        Some(nbt)
    }
    /// The state saved block state NBT names (`NbtUtils.readBlockState`), read tolerantly as
    /// the registry reads a saved palette entry: `Name` with `Properties`, or `id` with
    /// `properties`. None without a block name or for an unknown block.
    pub(super) fn block_state_from_nbt(
        &self,
        nbt: &horizon_core::nbt::Compound,
    ) -> Option<BlockStateId> {
        use horizon_core::nbt::Tag;
        let (name, properties) = match horizon_core::nbt::compound_field(nbt, "Name") {
            Some(Tag::String(name)) => (
                name.to_string_lossy(),
                horizon_core::nbt::string_properties(nbt, "Properties"),
            ),
            _ => match horizon_core::nbt::compound_field(nbt, "id") {
                Some(Tag::String(name)) => (
                    name.to_string_lossy(),
                    horizon_core::nbt::string_properties(nbt, "properties"),
                ),
                _ => return None,
            },
        };
        // Vanilla reads the name with `Identifier.parse`: a name without a namespace is
        // `minecraft:`'s.
        let name = horizon_core::identifier::Identifier::parse(&name).ok()?;
        let properties: Vec<(&str, &str)> = properties
            .iter()
            .map(|(key, value)| (key.as_str(), value.as_str()))
            .collect();
        self.pack
            .assets
            .registry
            .tolerant_state_id(&name.to_string(), &properties)
    }
    /// The default state of `block` (`minecraft:oak_stairs`, or `oak_stairs`):
    /// `Block.defaultBlockState`, the one a block takes when nothing else
    /// says. None for an unknown block.
    pub(super) fn block_state_default(&self, block: BlockKey) -> Option<BlockStateId> {
        super::api_values::default_state(block)
    }
    /// `BlockState.canBeReplaced()`: whether placing a block where this state stands
    /// replaces it (air, grass, water, snow layers). None for an unknown state.
    pub(super) fn block_state_replaceable(&self, state: BlockStateId) -> Option<bool> {
        self.block_tables().block_state_replaceable(state)
    }
    /// `BlockBehaviour.Properties.destroyTime`, as `BlockState.getDestroySpeed` reads it:
    /// stone 1.5, obsidian 50, bedrock -1 (it can't be broken). None for an unknown state.
    pub(super) fn block_state_destroy_speed(&self, state: BlockStateId) -> Option<f32> {
        self.block_tables().block_state_destroy_speed(state)
    }
    /// The explosion resistance the block of this state declares (`Block.getExplosionResistance`):
    /// stone 6, obsidian 1200, bedrock 3,600,000. None for an unknown state.
    pub(super) fn block_state_explosion_resistance(&self, state: BlockStateId) -> Option<f32> {
        self.block_tables().block_state_explosion_resistance(state)
    }
    /// `BlockState.getSoundType()`: its volume, pitch and the sound events for breaking,
    /// stepping on, placing, hitting and falling on it. None for an unknown state.
    pub(super) fn block_state_sound(&self, state: BlockStateId) -> Option<BlockSoundType> {
        self.block_tables().block_state_sound(state)
    }
    /// `BlockState.hasBlockEntity()`. None for an unknown state.
    pub(super) fn block_state_has_block_entity(&self, state: BlockStateId) -> Option<bool> {
        self.block_tables().block_state_has_block_entity(state)
    }
    /// `block_state_block_entity_type`: the factory the game uses to make the block entity of a
    /// block of this state (`BlockEntity::for_block`, the same call placement makes), named by
    /// `save::block_entity_id` (a barrel or trapped chest stays its own type). A mod's block
    /// answers the type a mod declared for it, as `new_block_entity` makes it. None for an unknown
    /// state and for a state whose block has no block entity.
    pub(super) fn block_state_block_entity_type(&self, state: BlockStateId) -> Option<String> {
        self.block_tables().block_state_block_entity_type(state)
    }
    /// `BlockState.getMapColor`: the state's `MapColor.id`, 0 for none. None for an unknown state.
    pub(super) fn block_state_map_color(&self, state: BlockStateId) -> Option<u8> {
        self.block_tables().block_state_map_color(state)
    }
    /// `MapColor.getColorFromPackedId`: decode a packed map pixel (upper 6 bits palette ID,
    /// lower 2 bits shade) to shaded RGBA bytes. Palette ID 0 and undefined IDs decode to
    /// transparent black.
    pub(super) fn block_state_map_color_rgba(&self, packed: u8) -> Option<[u8; 4]> {
        Some(horizon_client::blocks::map_color_rgba(packed))
    }
    /// The immutable local ordinals of `block`, independent of current world ID order.
    pub(super) fn block_states_of(&self, block: BlockKey) -> Option<BlockStateRange> {
        self.block_tables().block_states_of(block)
    }

    /// The properties of a resolved block, copied for the mod as plain data.
    pub(super) fn block_state_definition(&self, block: BlockKey) -> Option<Vec<StateProperty>> {
        self.block_tables().block_state_definition(block)
    }

    /// Match against the existing command registry definitions without allocating on the call.
    pub(super) fn block_state_matches(
        &self,
        state: BlockStateId,
        block: BlockKey,
        constraints: &[StateConstraint],
    ) -> Option<Result<bool, StateMatchError>> {
        self.block_tables()
            .block_state_matches(state, block, constraints)
    }

    /// `Item.getCraftingRemainder`: Horizon currently stores the remainder's
    /// item id, so the result is a single plain stack.
    pub(super) fn item_crafting_remainder(&self, stack: &ItemStack) -> Option<ItemStack> {
        crate::crafting::CraftingRemainder::crafting_remainder(self.res.items(), stack)
    }

    pub(in crate::game) fn crafting_remainder(&self, stack: &ItemStack) -> Option<ItemStack> {
        let mut remainder = self.item_crafting_remainder(stack);
        if !self.options.execution_role.is_client()
            && mod_api::__private::item_listens(mod_api::HookId::CraftingRemainder, &stack.item)
        {
            self.native_crafting_remainder(stack, &mut remainder);
        }
        remainder.filter(|value| value.count > 0)
    }

    pub(in crate::game) fn craft_grid_remainders(&self, recipe: &str) -> Vec<Option<ItemStack>> {
        self.recipes().remainders(
            &self.loop_context,
            recipe,
            &self.craft_grid[..self.craft_size * self.craft_size],
            self.craft_size,
            &|s| self.crafting_remainder(s),
        )
    }

    /// `Block.asItem`: the block's item name, including air for a block with
    /// no item; None if the block name is unknown.
    pub(super) fn block_item(&self, block: BlockKey) -> Option<mod_api::ItemKey> {
        let behaviours = self.res.behaviours();
        let id = super::api_values::behavior_block(block, behaviours)?;
        mod_api::__private::item_key(&behaviours.block_data(id).item)
    }

    /// `BlockItem.getBlock`: the block `item` places. The behaviour table
    /// keeps one binding per item that places a block (`wheat_seeds` to
    /// `wheat`), and the state table names it.
    pub(super) fn item_block(&self, item: ItemKey) -> Option<BlockKey> {
        let behaviours = self.res.behaviours();
        let id = mod_api::__private::item_key_id(item)?;
        let block = behaviours.item_binding(id)?.block;
        mod_api::__private::block_key(&behaviours.table.info(block).name)
    }
}

pub(super) fn match_state_properties(
    definition: &[(String, Vec<String>)],
    same_type: bool,
    has_value: impl Fn(&str, &str) -> bool,
    constraints: &[StateConstraint],
) -> Result<bool, StateMatchError> {
    let mut matches = same_type;
    for (index, constraint) in constraints.iter().enumerate() {
        let Some((_, values)) = definition.iter().find(|(name, _)| name == &constraint.name) else {
            return Err(StateMatchError::UnknownProperty(index as u32));
        };
        if !values.contains(&constraint.value) {
            return Err(StateMatchError::InvalidValue(index as u32));
        }
        matches &= has_value(&constraint.name, &constraint.value);
    }
    Ok(matches)
}

/// The command registries' block table of `registry` alone, built once: what
/// the parser checks properties against, whether a world is open or not.
pub(super) fn block_registries(registry: &BlockRegistry) -> Arc<Registries> {
    static CACHE: Mutex<Vec<(std::sync::Weak<dyn Send + Sync>, Arc<Registries>)>> =
        Mutex::new(Vec::new());
    let key = registry.state_table_identity();
    let mut cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((_, reg)) = cache.iter().find(|(cached, _)| cached.ptr_eq(&key)) {
        return reg.clone();
    }
    cache.retain(|(table, _)| table.strong_count() != 0);
    let reg = Arc::new(Registries {
        blocks: super::chat::block_properties(registry).into(),
        ..Registries::default()
    });
    cache.push((key, reg.clone()));
    reg
}

/// `BlockStateParser.parseForBlock` of the whole of `name`, NBT included, as
/// `/setblock` reads it; a state with NBT has no id.
pub(super) fn parse(
    reg: &Registries,
    registry: &BlockRegistry,
    name: &str,
) -> Option<BlockStateId> {
    let mut reader = Reader::new(name);
    let input = block::parse(&mut reader, reg, false).ok()?;
    if reader.can_read() || input.nbt.is_some() {
        return None;
    }
    let state = BlockState {
        name: input.id,
        properties: input.properties.into_iter().collect(),
    };
    registry.resolve(&state).ok()
}

/// `BlockStateParser.serialize`: the block, then `[key=value,...]` in the
/// state definition's (name) order.
pub(super) fn serialize(state: &BlockState) -> String {
    if state.properties.is_empty() {
        return state.name.clone();
    }
    let properties: Vec<String> = state
        .properties
        .iter()
        .map(|(key, value)| format!("{key}={value}"))
        .collect();
    format!("{}[{}]", state.name, properties.join(","))
}

/// `Util.makeDescriptionId`: `<kind>.<namespace>.<path>`, `/` in the path as `.`.
fn description_id(kind: &str, id: &str) -> Option<String> {
    let (namespace, path) = id.split_once(':')?;
    Some(format!("{kind}.{namespace}.{}", path.replace('/', ".")))
}

impl crate::crafting::CraftingRemainder for Game<'_> {
    fn crafting_remainder(&self, stack: &ItemStack) -> Option<ItemStack> {
        Game::crafting_remainder(self, stack)
    }
}

#[cfg(test)]
#[path = "native_block_states/tests.rs"]
mod tests;

#[cfg(test)]
#[path = "native_block_states/facts_tests.rs"]
mod facts_tests;

#[cfg(test)]
#[path = "native_block_states/crafting_remainder_tests.rs"]
mod crafting_remainder_tests;
