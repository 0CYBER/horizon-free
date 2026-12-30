//! Vanished (`PlayerView::hidden`) players must not be targeted by mobs or trigger hostile
//! proximity effects (creeper fuse, enderman stare, warden targeting).
use super::goals::{Cx, Goal};
use super::hostile::Swell;
use super::species::Species;
use super::{Mob, MobWorld, Who};
use horizon_core::geometry::{Axis, Vec3, VoxelShape};
use horizon_core::nbt::Tag;
use horizon_world::{
    block_collision::BlockCollisionRegistry,
    block_landing::{BlockLandingRegistry, FallDefinition, LandingDefinition},
    collision::CachedCollisionRegistry,
    movement_properties::MovementProperties,
    registry::{BlockRegistry, BlockStateId},
};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;

#[test]
fn hidden_player_is_untargetable_by_mobs_and_hostile_triggers() {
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
        air: BlockStateId(0),
        woods: Default::default(),
        sign_texts: Default::default(),
        experience: Default::default(),
        contacts: Default::default(),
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
    let data = crate::mobs::MobData::fallback(&facts);
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let root = std::env::temp_dir().join(format!(
        "horizon-vanish-target-{}-{}",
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

    let mut visible_player = super::world::test_player(Vec3::new(2.0, 64.0, 0.5));
    // Look straight at the mob standing at (0.5, 64.0, 0.5) so Enderman stare triggers when visible.
    visible_player.look = [-1.0, 0.0, 0.0];
    let mut hidden_player = visible_player.clone();
    hidden_player.hidden = true;

    let make_world = |player| MobWorld {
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
        player: Some(player),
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
        pvp: true,
        mob_drops: true,
        max_entity_cramming: 24,
        difficulty: super::spawning::LocalDifficulty::new(2, 1000, 0, 0.0),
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

    let w_visible = make_world(visible_player);
    let w_hidden = make_world(hidden_player);

    // 1. TargetInfo::can_be_seen_as_enemy flips off for hidden players.
    assert!(
        w_visible
            .target_info(Who::Player)
            .unwrap()
            .can_be_seen_as_enemy
    );
    assert!(
        !w_hidden
            .target_info(Who::Player)
            .unwrap()
            .can_be_seen_as_enemy
    );

    // 2. General hostile targeting (`can_target_player`) and active target drop.
    let mut zombie_kind = super::sensor_scan_tests::kind();
    {
        let ty = Arc::make_mut(&mut zombie_kind);
        ty.id = "minecraft:zombie".into();
        ty.species = Species::Zombie;
        ty.category = "monster".into();
        ty.flags.animal = false;
    }
    let mut zombie = Mob::new(1, zombie_kind, Vec3::new(0.5, 64.0, 0.5), 0.0);
    assert!(zombie.can_target_player(&w_visible, 16.0, false));
    assert!(!zombie.can_target_player(&w_hidden, 16.0, false));
    zombie.ai.target = Some(Who::Player);
    super::ai::drop_invalid_player_target(&mut zombie, &w_visible);
    assert_eq!(zombie.ai.target, Some(Who::Player));
    super::ai::drop_invalid_player_target(&mut zombie, &w_hidden);
    assert_eq!(zombie.ai.target, None);

    // 3. Creeper Swell goal refuses to fuse on a hidden player.
    let mut creeper_kind = super::sensor_scan_tests::kind();
    {
        let ty = Arc::make_mut(&mut creeper_kind);
        ty.id = "minecraft:creeper".into();
        ty.species = Species::Creeper;
        ty.category = "monster".into();
        ty.flags.animal = false;
    }
    let mut creeper = Mob::new(2, creeper_kind, Vec3::new(0.5, 64.0, 0.5), 0.0);
    creeper.ai.target = Some(Who::Player);
    let mut swell = Swell::default();
    let mut test_level = crate::health::TestLevel::new(0);
    let mut events = Vec::new();
    {
        let mut cx = Cx {
            w: &w_visible,
            level: &mut test_level.level(),
            events: &mut events,
        };
        assert!(swell.can_use(&mut creeper, &mut cx));
    }
    {
        let mut cx = Cx {
            w: &w_hidden,
            level: &mut test_level.level(),
            events: &mut events,
        };
        assert!(!swell.can_use(&mut creeper, &mut cx));
    }

    // 4. Enderman stare ignores hidden players.
    let mut enderman_kind = super::sensor_scan_tests::kind();
    {
        let ty = Arc::make_mut(&mut enderman_kind);
        ty.id = "minecraft:enderman".into();
        ty.species = Species::Enderman;
        ty.eye_height = 1.62;
    }
    let enderman = Mob::new(3, enderman_kind, Vec3::new(0.5, 64.0, 0.5), 0.0);
    assert!(super::enderman::stared_at(&enderman, &w_visible));
    assert!(!super::enderman::stared_at(&enderman, &w_hidden));

    // 5. Warden targeting ignores hidden players.
    assert!(super::warden::can_target(&w_visible, 4, Who::Player));
    assert!(!super::warden::can_target(&w_hidden, 4, Who::Player));
}
