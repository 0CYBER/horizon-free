use super::super::goals::{JUMP, LOOK, MOVE, TARGET};
use super::super::riders::drive;
use super::super::species::Species;
use super::super::{Mob, MobWorld};
use horizon_core::geometry::{Axis, Vec3, VoxelShape};
use horizon_core::nbt::Tag;
use horizon_world::{
    block_collision::BlockCollisionRegistry,
    block_landing::{BlockLandingRegistry, FallDefinition, LandingDefinition},
    collision::CachedCollisionRegistry,
    movement_properties::MovementProperties,
    registry::{BlockRegistry, BlockStateId},
};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::Arc;

const CONTROLLED: u8 = MOVE | JUMP | LOOK;

/// `Ravager.updateControlFlags` checks `EntityTypeTags.RAIDERS` (`minecraft:raiders`)
/// on the controlling mob passenger, so pack tag changes and custom entity types take
/// effect instead of a hardcoded species list.
#[test]
fn ravager_steering_follows_resolved_raiders_tag() {
    let states = vec![Tag::compound([("id", Tag::String("minecraft:air".into()))])];
    let registry = BlockRegistry::from_nbt(&Tag::compound([
        ("DataVersion", Tag::Int(horizon_world::DATA_VERSION)),
        ("states", Tag::List(states.clone())),
        ("defaults", Tag::compound([("minecraft:air", Tag::Int(0))])),
    ]))
    .unwrap();
    let sound: Arc<str> = Arc::from("");
    let facts = crate::blocks::BlockFacts {
        states: vec![crate::blocks::StateFacts {
            name: Arc::from("minecraft:air"),
            emission: 0,
            dynamic_light: false,
            dampening: 0,
            skylight_down: true,
            shape_occlusion: false,
            can_occlude: false,
            solid_render: false,
            hardness: 0.0,
            requires_tool: false,
            replaceable: true,
            random_ticks: false,
            block_entity: false,
            render_shape: crate::blocks::RenderShape::Model,
            destroy_overlay: false,
            full_collision: false,
            friction: 0.6,
            explosion_resistance: 0.0,
            item: Arc::from("minecraft:air"),
            pick_item: Arc::from("minecraft:air"),
            sounds: crate::blocks::Sounds {
                volume: 1.0,
                pitch: 1.0,
                break_sound: sound.clone(),
                step: sound.clone(),
                place: sound.clone(),
                hit: sound.clone(),
                fall: sound,
            },
            fluid: crate::blocks::Fluid::None,
            fluid_level: 0,
            fluid_falling: false,
            waterlogged: false,
            random_offset: false,
            outline_offset: false,
            spawn_terrain_particles: true,
            legacy_solid: false,
            sturdy_full: 0,
            classes: Arc::from([]),
            outline: Arc::from([]),
            outline_edges: Arc::from([]),
            map_color: 0,
        }]
        .into(),
        contacts: Default::default(),
        air: BlockStateId(0),
        woods: Default::default(),
        sign_texts: Default::default(),
        experience: Default::default(),
    };
    let empty = VoxelShape::empty();
    let (min, max) = empty.discrete_bounds();
    let coords = |axis| {
        Tag::LongArray(
            empty
                .coordinates(axis)
                .iter()
                .map(|v| v.to_bits() as i64)
                .collect(),
        )
    };
    let empty_shape = Tag::compound([
        ("occupied", Tag::ByteArray(Vec::new())),
        ("cube", Tag::Byte(i8::from(empty.is_cube()))),
        ("cube_axes", Tag::Byte(0)),
        ("discrete_min", Tag::IntArray(min.to_vec())),
        ("discrete_max", Tag::IntArray(max.to_vec())),
        ("x", coords(Axis::X)),
        ("y", coords(Axis::Y)),
        ("z", coords(Axis::Z)),
    ]);
    let collision = Arc::new(
        BlockCollisionRegistry::new(Arc::new(
            CachedCollisionRegistry::from_nbt(
                &Tag::compound([
                    ("DataVersion", Tag::Int(horizon_world::DATA_VERSION)),
                    ("states", Tag::List(states.clone())),
                    ("shapes", Tag::List(vec![empty_shape])),
                    ("cached_shapes", Tag::IntArray(vec![0])),
                ]),
                &registry,
            )
            .unwrap(),
        ))
        .unwrap(),
    );
    let suffocation = crate::mobs::suffocation::bind(collision.clone(), &BTreeSet::new()).unwrap();
    let fluids =
        crate::motion::FluidResources::from_registry(&registry, &facts, &BTreeSet::new()).unwrap();
    let attributes = Arc::new(
        horizon_world::attributes::entity::Catalog::from_json(&serde_json::json!({
            "data_version": horizon_world::DATA_VERSION,
            "attributes": [],
            "entities": {},
        }))
        .unwrap(),
    );
    let float = |v: f32| Tag::Float(v.to_bits());
    let properties = MovementProperties::from_nbt(
        &Tag::compound([
            ("DataVersion", Tag::Int(horizon_world::DATA_VERSION)),
            ("states", Tag::List(states)),
            (
                "blocks",
                Tag::compound([(
                    "minecraft:air",
                    Tag::compound([
                        ("friction", float(0.6)),
                        ("speedFactor", float(1.0)),
                        ("jumpFactor", float(1.0)),
                        ("bounceRestitution", float(0.0)),
                        ("fallDistanceReduction", float(0.0)),
                        ("fenceGate", Tag::Byte(0)),
                    ]),
                )]),
            ),
        ]),
        &registry,
    )
    .unwrap();
    let movement = properties.bind(&Default::default()).unwrap();
    let landing = BlockLandingRegistry::new(
        &properties,
        &BTreeMap::from([(
            "minecraft:air".to_owned(),
            LandingDefinition {
                fall: FallDefinition::Default,
                shelf_mushroom_bounce: false,
            },
        )]),
    )
    .unwrap();
    let mut data = crate::mobs::MobData::fallback(&facts);
    data.entity_tags.insert(
        "minecraft:raiders".to_owned(),
        HashSet::from(["minecraft:pillager".to_owned()]),
    );
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let root = std::env::temp_dir().join(format!(
        "horizon-ravager-steering-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    ));
    std::fs::create_dir_all(root.join("data/minecraft/worldgen/biome")).unwrap();
    let biomes = crate::biome::Biomes::load_for_server(
        &horizon_assets::resource_source::ResourceRoot::directory(root.clone()),
    )
    .unwrap();
    std::fs::remove_dir_all(&root).unwrap();
    let block_tags = HashMap::new();
    let world = crate::world::World::new(BlockStateId(0), 0);
    let no_climbing = BTreeSet::new();
    let climbing = horizon_world::climbing::ClimbingRegistry::new(
        &registry,
        &no_climbing,
        &no_climbing,
        &no_climbing,
    )
    .unwrap();
    let lid_openers = HashMap::new();
    let base_world = MobWorld {
        mob_maps: horizon_client::neoforge_mob_maps::NeoForgeMobMaps::vanilla(),
        goal_host: None,
        teams: Default::default(),
        professions: crate::mobs::villager::profession_table(),
        loop_context: crate::test_resources::server_loop_context(),
        world: &world,
        registry: &registry,
        facts: &facts,
        fluid_tables: &fluids,
        attributes: &attributes,
        movement: &movement,
        climbing: &climbing,
        collision: &collision,
        suffocation: &suffocation,
        data: &data,
        player: None,
        player_identity: None,
        player_selection: None,
        controlling_player_movement: None,
        nearest_player: None,
        fake_despawn_distance_sqr: None,
        others: &[],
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
        day_time: 1000,
        raining: false,
        thundering: false,
        level: horizon_core::LevelKey::OVERWORLD,
        block_tags: &block_tags,
        landing: &landing,
        biomes: &biomes,
        behaviours: None,
        block_registries: None,
        enabled_features: None,
        api_level: None,
        mob_griefing: true,
        universal_anger: false,
        pvp: false,
        mob_drops: true,
        max_entity_cramming: 24,
        difficulty: crate::mobs::spawning::LocalDifficulty::new(2, 1000, 0, 0.0),
        dimension_type: horizon_world::dimension_type::DimensionFacts::overworld(),
        world_seed: 0,
        sea_level: 63,
        items: None,
        lid_openers: &lid_openers,
        mod_effects: None,
        mob_hooks: None,
        asks_animal_tame: false,
        asks_living_destroy_block: false,
        asks_baby_spawn: false,
        asks_is_ladder: false,
        border: None,
        compact_tickets: None,
        section_writer: None,
    };

    let items = crate::items::Items::empty();
    let mob_with_id = |id: u32, species: Species, kind_id: &str| {
        let mut kind = (*crate::mobs::sensor_scan_tests::kind()).clone();
        kind.species = species;
        kind.id = kind_id.into();
        Mob::new(id, Arc::new(kind), Vec3::ZERO, 0.0)
    };
    let drive_flags = |vehicle_species: Species,
                       rider_species: Species,
                       rider_id: &str,
                       pack_tags: Option<&HashMap<String, HashSet<String>>>| {
        let mut vehicle = mob_with_id(
            1,
            vehicle_species,
            &format!(
                "minecraft:{}",
                super::super::species::def(vehicle_species).name
            ),
        );
        let mut rider = mob_with_id(2, rider_species, rider_id);
        rider.extra.mount = Some(vehicle.id);
        vehicle.extra.rider = Some(rider.id);
        let passengers = [rider.seen(None, &items)];
        let w = MobWorld {
            passenger_objects: &passengers,
            entity_tags: pack_tags,
            ..base_world.clone()
        };
        drive(&mut vehicle, &w);
        vehicle.ai.goals.disabled
    };

    // Default tag from MobData::entity_tags: pillager is a raider, zombie is not.
    assert_eq!(
        drive_flags(
            Species::Ravager,
            Species::Pillager,
            "minecraft:pillager",
            None
        ) & (CONTROLLED | TARGET),
        0
    );
    assert_eq!(
        drive_flags(Species::Ravager, Species::Zombie, "minecraft:zombie", None)
            & (CONTROLLED | TARGET),
        CONTROLLED | TARGET
    );

    // Pack override: removes pillager from minecraft:raiders, adds zombie and a custom entity type.
    let pack_tags = HashMap::from([(
        "minecraft:raiders".to_owned(),
        HashSet::from([
            "minecraft:zombie".to_owned(),
            "example:custom_raider".to_owned(),
        ]),
    )]);
    assert_eq!(
        drive_flags(
            Species::Ravager,
            Species::Pillager,
            "minecraft:pillager",
            Some(&pack_tags)
        ) & (CONTROLLED | TARGET),
        CONTROLLED | TARGET
    );
    assert_eq!(
        drive_flags(
            Species::Ravager,
            Species::Zombie,
            "minecraft:zombie",
            Some(&pack_tags)
        ) & (CONTROLLED | TARGET),
        0
    );
    assert_eq!(
        drive_flags(
            Species::Ravager,
            Species::Zombie,
            "example:custom_raider",
            Some(&pack_tags)
        ) & (CONTROLLED | TARGET),
        0
    );

    // Non-ravager vehicles still disable CONTROLLED even when the rider is in minecraft:raiders.
    assert_eq!(
        drive_flags(
            Species::Spider,
            Species::Zombie,
            "minecraft:zombie",
            Some(&pack_tags)
        ) & CONTROLLED,
        CONTROLLED
    );
    // A pack's non_controlling_rider tag removes a rider's control.
    let non_controlling = HashMap::from([(
        "minecraft:non_controlling_rider".to_owned(),
        HashSet::from(["minecraft:pillager".to_owned()]),
    )]);
    assert_eq!(
        drive_flags(
            Species::Spider,
            Species::Pillager,
            "minecraft:pillager",
            None
        ) & (CONTROLLED | TARGET),
        CONTROLLED,
        "a spider disables CONTROLLED for a pillager rider by default"
    );
    assert_eq!(
        drive_flags(
            Species::Spider,
            Species::Pillager,
            "minecraft:pillager",
            Some(&non_controlling)
        ) & (CONTROLLED | TARGET),
        0,
        "the pack's non_controlling_rider tag clears the spider's disabled flags"
    );
}
