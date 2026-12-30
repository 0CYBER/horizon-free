//! Registration state, separate from dispatch operations.
use super::*;

/// What every mod's [`Hooks::register`](crate::Hooks::register) attached.
#[derive(Default)]
pub(crate) struct Installed {
    pub(crate) menu_recipe_books: HashMap<String, crate::parts::menus::MenuBookDeclaration>,
    pub(crate) recipe_book_types: HashMap<String, String>,
    pub(crate) game_rule_categories: Vec<String>,
    pub(crate) game_rules: Vec<crate::GameRuleDecl>,
    pub(crate) custom_stats: Vec<String>,
    pub(crate) game_rule_slots: Vec<u32>,
    pub(crate) keys: Parts,
    pub(crate) tags: TagParts,
    pub(crate) block_entity_types: Vec<BlockEntityTypeDecl>,
    pub(crate) block_entity_transforms: HashMap<String, Arc<dyn crate::BlockEntityTransform>>,
    pub(crate) entity_attributes: Vec<EntityAttributeDeclaration>,
    pub(crate) world_fluids: Vec<(String, crate::WorldFluid)>,
    pub(crate) entity_attribute_modifications: Vec<EntityAttributeModification>,
    pub(crate) attributes: Vec<super::attributes::AttributeDeclaration>,
    pub(crate) attribute_widenings: Vec<super::attributes::AttributeBoundsWidening>,
    pub(crate) general_entity_types: Vec<crate::parts::entity_types::GeneralEntityTypeDeclaration>,
    pub(crate) spawn_placements: Vec<SpawnPlacementDeclaration>,
    pub(crate) entity_part_states: Vec<crate::entity::part_state::EntityPartStateDeclaration>,
    /// Entity types requesting per-entity `entity_tick_pre`/`entity_tick_post` delivery
    /// (`Some(kind)` for one type, `None` for every entity).
    pub(crate) entity_tick_each: Vec<Option<Box<str>>>,
    pub(crate) biome_modifiers: Vec<BiomeModifierDeclaration>,
    pub(crate) biome_regions: Vec<BiomeRegionDeclaration>,
    pub(crate) mod_registries: HashMap<String, horizon_mod_runtime::registry_keys::Names>,
    pub(crate) datapack_registries:
        Vec<crate::world::datapack_registry::DatapackRegistryDeclaration>,
    pub(crate) registry_keys: horizon_mod_runtime::registry_keys::Requests,
    pub(crate) effects: OnceLock<horizon_mod_runtime::registry_keys::Effects>,
    pub(crate) resolved_block_entity_types: OnceLock<horizon_mod_runtime::registry_keys::Names>,
    pub(crate) fluids: OnceLock<horizon_mod_runtime::registry_keys::Fluids>,
    pub(crate) resolved_items: OnceLock<horizon_mod_runtime::registry_keys::Names>,
    pub(crate) resolved_game_events: OnceLock<horizon_mod_runtime::registry_keys::Names>,
    pub(crate) resolved_entity_types: OnceLock<horizon_mod_runtime::registry_keys::Names>,
    pub(crate) resolved_menus: std::sync::RwLock<Option<horizon_mod_runtime::registry_keys::Names>>,
    pub(crate) resolved_blocks: OnceLock<Arc<horizon_mod_runtime::block_definitions::Blocks>>,
    pub(crate) particles: OnceLock<horizon_mod_runtime::registry_keys::Particles>,
    /// The ticket controllers the mods registered; a [`TicketController`]'s slot indexes it.
    pub(crate) controllers: Vec<ControllerInfo>,
    pub(crate) mod_hooks: HashMap<&'static str, ModHookRoute>,
    pub(crate) arm_poses: Vec<crate::client::arm_pose::PoseInfo>,
    pub(crate) structure_types: Vec<crate::world::structure_type::StructureTypeInfo>,
    pub(crate) pool_element_types: Vec<(String, Arc<dyn crate::PoolElementType>)>,
    pub(crate) structure_candidates: Vec<crate::world::structure_candidate::StructureCandidateInfo>,
    pub(crate) structure_placement_types:
        Vec<crate::world::structure_placement_type::StructurePlacementTypeDeclaration>,
    pub(crate) dimensions: Vec<crate::world::dimension::DimensionInfo>,
    pub(crate) preset_spawn_centers: Vec<(Box<str>, Arc<dyn crate::PresetSpawnCenter>)>,
    pub(crate) chunk_generators: Vec<crate::world::chunk_generator::ChunkGeneratorInfo>,
    /// `(level, generator)` of each `replace_level_generator`, the generator's full id.
    pub(crate) level_generators: Vec<(Box<str>, Box<str>)>,
    pub(crate) biome_sources: Vec<crate::world::biome_source::BiomeSourceInfo>,
    pub(crate) biome_mapper_types: Vec<crate::world::biome_source::BiomeMapperTypeInfo>,
    pub(crate) density_function_types: Vec<crate::world::density_function::DensityFunctionTypeInfo>,
    pub(crate) feature_types: Vec<crate::world::feature_type::FeatureTypeInfo>,
    pub(crate) placement_modifier_types:
        Vec<crate::world::placement_modifier_type::PlacementModifierTypeDeclaration>,
    pub(crate) holder_set_types: Vec<crate::world::holder_set_type::HolderSetTypeInfo>,
    /// Loading warnings, by owning mod id, in registration order.
    pub(crate) warnings: Vec<(String, crate::LoadingMessage)>,
    pub(crate) hook_bits: Vec<bool>,
    pub(crate) tag_hook_bits: Vec<bool>,
}
