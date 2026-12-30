use super::{BlockCollisionRegistry, BlockFacts, MobWorld, Seen};
use crate::mobs::{MobData, MobTypes, spawning::LocalDifficulty, suffocation};

/// What every mob test world reads from its resource root. Tests only read
/// it (each builds its own `World` over it), so the vanilla root's copy is
/// loaded once per test process: the load took most of a mob test's time.
pub(in crate::mobs) struct TestResources {
    pub(in crate::mobs) assets: crate::assets::Assets,
    facts: BlockFacts,
    motion: crate::motion::MotionResources,
    data: MobData,
    pub(in crate::mobs) types: MobTypes,
    biomes: crate::biome::Biomes,
    items: crate::items::Items,
    collision: std::sync::Arc<BlockCollisionRegistry<'static>>,
    suffocation: horizon_world::suffocation::SuffocationRegistry<'static>,
}
impl TestResources {
    /// `None` when `root` has no prepared vanilla data.
    pub(in crate::mobs) fn load(root: &std::path::Path) -> Option<Self> {
        if !root.join("entity-types.json").exists()
            || !root.join("movement-properties.nbt").exists()
        {
            return None;
        }
        let assets = crate::assets::Assets::load(root).unwrap();
        let registry = assets.registry;
        let facts = BlockFacts::load(root, registry).unwrap();
        let motion = crate::motion::MotionResources::load(root, &assets).unwrap();
        let source = horizon_assets::resource_source::ResourceRoot::directory(root.to_path_buf());
        let data = MobData::load(&source, &facts);
        let types = MobTypes::load(root).unwrap();
        let biomes = crate::biome::Biomes::load(&source).unwrap();
        let defaults = horizon_world::item_defaults::read(root).unwrap();
        let items = crate::items::Items::load(
            root,
            registry,
            &facts,
            &horizon_world::loot::PackOverlay::NONE,
            &defaults,
        )
        .unwrap();
        let collision = std::sync::Arc::new(crate::collisions::load(root, registry).unwrap());
        let suffocation = suffocation::bind(collision.clone(), &motion.causes_suffocation).unwrap();
        Some(Self {
            assets,
            facts,
            motion,
            data,
            types,
            biomes,
            items,
            collision,
            suffocation,
        })
    }
    /// The checkout's prepared vanilla data, loaded on first use; `None`
    /// when it is missing.
    pub(super) fn vanilla() -> Option<&'static Self> {
        static VANILLA: std::sync::OnceLock<Option<TestResources>> = std::sync::OnceLock::new();
        VANILLA
            .get_or_init(|| {
                let root = std::env::var_os("HORIZON_TEST_RESOURCES")
                    .map(std::path::PathBuf::from)
                    .unwrap_or_else(|| {
                        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                            .join("../../.local/horizon-client")
                            .join(horizon_core::VANILLA_VERSION)
                    });
                Self::load(&root)
            })
            .as_ref()
    }
    pub(in crate::mobs) fn world<'a>(
        &'a self,
        world: &'a crate::world::World,
        others: &'a [Seen],
        lid_openers: &'a std::collections::HashMap<(i32, i32, i32), i32>,
    ) -> MobWorld<'a> {
        MobWorld {
            mob_maps: horizon_client::neoforge_mob_maps::NeoForgeMobMaps::vanilla(),
            goal_host: None,
            teams: Default::default(),
            professions: crate::mobs::villager::profession_table(),
            loop_context: crate::test_resources::server_loop_context(),
            behaviours: None,
            block_registries: None,
            enabled_features: None,
            api_level: None,
            world,
            registry: self.assets.registry,
            facts: &self.facts,
            fluid_tables: &self.motion.fluids,
            attributes: &self.motion.attributes,
            movement: &self.motion.blocks,
            climbing: &self.motion.climbing,
            collision: &self.collision,
            suffocation: &self.suffocation,
            data: &self.data,
            player: None,
            player_identity: None,
            player_selection: None,
            controlling_player_movement: None,
            nearest_player: None,
            fake_despawn_distance_sqr: None,
            others,
            live_mobs: None,
            dragons: Vec::new(),
            armor_stands: &[],
            leash_boats: &[],
            who_lookup: None,
            foreign: None,
            others_grid: None,
            others_index: None,
            passenger_objects: &[],
            others_villagers: None,
            village: None,
            species_slots: None,
            others_solid: None,
            solid_entities: &[],
            vehicles: None,
            daylight: true,
            monsters_burn: false,
            entity_tags: None,
            game_time: 1000,
            day_time: 18000,
            raining: false,
            thundering: false,
            level: horizon_core::LevelKey::OVERWORLD,
            block_tags: &self.items.block_tags,
            landing: &self.motion.landing,
            biomes: &self.biomes,
            mob_griefing: true,
            universal_anger: false,
            pvp: false,
            mob_drops: true,
            max_entity_cramming: 24,
            difficulty: LocalDifficulty::new(2, 18000, 0, 0.0),
            dimension_type: horizon_world::dimension_type::DimensionFacts::overworld(),
            world_seed: 0,
            sea_level: 63,
            items: Some(&self.items),
            lid_openers,
            mod_effects: None,
            mob_hooks: None,
            asks_animal_tame: false,
            asks_living_destroy_block: false,
            asks_baby_spawn: false,
            asks_is_ladder: false,
            border: None,
            compact_tickets: None,
            section_writer: None,
        }
    }
}
