use super::*;
use horizon_core::geometry::{Axis, VoxelShape};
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

fn shape_tag(shape: &VoxelShape) -> Tag {
    let (min, max) = shape.discrete_bounds();
    let coords = |axis| {
        Tag::LongArray(
            shape
                .coordinates(axis)
                .iter()
                .map(|v| v.to_bits() as i64)
                .collect(),
        )
    };
    let occupied = if shape.is_empty() {
        Vec::new()
    } else {
        vec![1_u8]
    };
    let cube = i8::from(shape.is_cube());
    Tag::compound([
        ("occupied", Tag::ByteArray(occupied)),
        ("cube", Tag::Byte(cube)),
        ("cube_axes", Tag::Byte(if cube != 0 { 7 } else { 0 })),
        ("discrete_min", Tag::IntArray(min.to_vec())),
        ("discrete_max", Tag::IntArray(max.to_vec())),
        ("x", coords(Axis::X)),
        ("y", coords(Axis::Y)),
        ("z", coords(Axis::Z)),
    ])
}

fn state_facts(name: &str, solid: bool) -> crate::blocks::StateFacts {
    let sound: Arc<str> = Arc::from("");
    crate::blocks::StateFacts {
        name: Arc::from(name),
        emission: 0,
        dynamic_light: false,
        dampening: 0,
        skylight_down: !solid,
        shape_occlusion: solid,
        can_occlude: solid,
        solid_render: solid,
        hardness: if solid { 1.5 } else { 0.0 },
        requires_tool: false,
        replaceable: !solid && name == "minecraft:air",
        random_ticks: false,
        block_entity: false,
        render_shape: crate::blocks::RenderShape::Model,
        destroy_overlay: false,
        full_collision: solid,
        friction: 0.6,
        explosion_resistance: 0.0,
        item: Arc::from(name),
        pick_item: Arc::from(name),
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
        legacy_solid: solid,
        sturdy_full: if solid { 0x3f } else { 0 },
        classes: Arc::from([]),
        outline: Arc::from([]),
        outline_edges: Arc::from([]),
        map_color: 0,
    }
}

struct Shared {
    registry: &'static BlockRegistry,
    facts: crate::blocks::BlockFacts,
    collision: Arc<BlockCollisionRegistry<'static>>,
    suffocation: horizon_world::suffocation::SuffocationRegistry<'static>,
    fluids: crate::motion::FluidResources,
    attributes: Arc<horizon_world::attributes::entity::Catalog>,
    movement: horizon_world::movement_properties::BoundMovementProperties,
    landing: BlockLandingRegistry,
    data: crate::mobs::MobData,
    biomes: crate::biome::Biomes,
    block_tags: HashMap<String, HashSet<String>>,
    climbing: horizon_world::climbing::ClimbingRegistry<'static>,
    lid_openers: HashMap<(i32, i32, i32), i32>,
    items: crate::items::Items,
}

fn shared() -> &'static Shared {
    static SHARED: std::sync::OnceLock<Shared> = std::sync::OnceLock::new();
    SHARED.get_or_init(|| {
        let states = vec![
            Tag::compound([("id", Tag::String("minecraft:air".into()))]),
            Tag::compound([("id", Tag::String("minecraft:stone".into()))]),
            Tag::compound([("id", Tag::String("minecraft:lectern".into()))]),
            Tag::compound([
                ("id", Tag::String("minecraft:red_bed".into())),
                (
                    "properties",
                    Tag::compound([
                        ("part", Tag::String("head".into())),
                        ("occupied", Tag::String("false".into())),
                    ]),
                ),
            ]),
        ];
        let defaults = Tag::compound([
            ("minecraft:air", Tag::Int(0)),
            ("minecraft:stone", Tag::Int(1)),
            ("minecraft:lectern", Tag::Int(2)),
            ("minecraft:red_bed", Tag::Int(3)),
        ]);
        let registry: &'static BlockRegistry = Box::leak(Box::new(
            BlockRegistry::from_nbt(&Tag::compound([
                ("DataVersion", Tag::Int(horizon_world::DATA_VERSION)),
                ("states", Tag::List(states.clone())),
                ("defaults", defaults),
            ]))
            .unwrap(),
        ));
        let facts = crate::blocks::BlockFacts {
            states: vec![
                state_facts("minecraft:air", false),
                state_facts("minecraft:stone", true),
                state_facts("minecraft:lectern", true),
                state_facts("minecraft:red_bed", false),
            ],
            air: BlockStateId(0),
            woods: Default::default(),
            sign_texts: Default::default(),
            experience: Default::default(),
            contacts: Default::default(),
        };
        let empty_shape = shape_tag(&VoxelShape::empty());
        let full_shape = shape_tag(&VoxelShape::block());
        let collision = Arc::new(
            BlockCollisionRegistry::new(Arc::new(
                CachedCollisionRegistry::from_nbt(
                    &Tag::compound([
                        ("DataVersion", Tag::Int(horizon_world::DATA_VERSION)),
                        ("states", Tag::List(states.clone())),
                        ("shapes", Tag::List(vec![empty_shape, full_shape])),
                        ("cached_shapes", Tag::IntArray(vec![0, 1, 1, 0])),
                    ]),
                    registry,
                )
                .unwrap(),
            ))
            .unwrap(),
        );
        let suffocation =
            crate::mobs::suffocation::bind(collision.clone(), &BTreeSet::new()).unwrap();
        let fluids =
            crate::motion::FluidResources::from_registry(registry, &facts, &BTreeSet::new())
                .unwrap();
        let attributes = Arc::new(
            horizon_world::attributes::entity::Catalog::from_json(&serde_json::json!({
                "data_version": horizon_world::DATA_VERSION,
                "attributes": [],
                "entities": {},
            }))
            .unwrap(),
        );
        let float = |v: f32| Tag::Float(v.to_bits());
        let block_props = || {
            Tag::compound([
                ("friction", float(0.6)),
                ("speedFactor", float(1.0)),
                ("jumpFactor", float(1.0)),
                ("bounceRestitution", float(0.0)),
                ("fallDistanceReduction", float(0.0)),
                ("fenceGate", Tag::Byte(0)),
            ])
        };
        let properties = MovementProperties::from_nbt(
            &Tag::compound([
                ("DataVersion", Tag::Int(horizon_world::DATA_VERSION)),
                ("states", Tag::List(states)),
                (
                    "blocks",
                    Tag::compound([
                        ("minecraft:air", block_props()),
                        ("minecraft:stone", block_props()),
                        ("minecraft:lectern", block_props()),
                        ("minecraft:red_bed", block_props()),
                    ]),
                ),
            ]),
            registry,
        )
        .unwrap();
        let movement = properties.bind(&Default::default()).unwrap();
        let landing = BlockLandingRegistry::new(
            &properties,
            &BTreeMap::from([
                (
                    "minecraft:air".to_owned(),
                    LandingDefinition {
                        fall: FallDefinition::Default,
                        shelf_mushroom_bounce: false,
                    },
                ),
                (
                    "minecraft:stone".to_owned(),
                    LandingDefinition {
                        fall: FallDefinition::Default,
                        shelf_mushroom_bounce: false,
                    },
                ),
                (
                    "minecraft:lectern".to_owned(),
                    LandingDefinition {
                        fall: FallDefinition::Default,
                        shelf_mushroom_bounce: false,
                    },
                ),
                (
                    "minecraft:red_bed".to_owned(),
                    LandingDefinition {
                        fall: FallDefinition::Default,
                        shelf_mushroom_bounce: false,
                    },
                ),
            ]),
        )
        .unwrap();
        let data = crate::mobs::MobData::fallback(&facts);
        let root =
            std::env::temp_dir().join(format!("horizon-villager-fixture-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("data/minecraft/worldgen/biome")).unwrap();
        let biomes = crate::biome::Biomes::load_for_server(
            &horizon_assets::resource_source::ResourceRoot::directory(root.clone()),
        )
        .unwrap();
        let _ = std::fs::remove_dir_all(&root);
        let no_climbing = BTreeSet::new();
        let climbing = horizon_world::climbing::ClimbingRegistry::new(
            registry,
            &no_climbing,
            &no_climbing,
            &no_climbing,
        )
        .unwrap();
        let items = crate::test_resources::villager_food_items(
            &crate::test_resources::VANILLA_VILLAGER_FOOD,
        );
        Shared {
            registry,
            facts,
            collision,
            suffocation,
            fluids,
            attributes,
            movement,
            landing,
            data,
            biomes,
            block_tags: HashMap::new(),
            climbing,
            lid_openers: HashMap::new(),
            items,
        }
    })
}

pub(crate) struct Fixture {
    shared: &'static Shared,
    pub world: crate::world::World,
}

impl Fixture {
    pub fn new() -> Self {
        let shared = shared();
        let mut world = crate::world::World::new(BlockStateId(0), 0);
        for cx in -1..=1 {
            for cz in -1..=1 {
                world
                    .chunks
                    .insert((cx, cz), Arc::new(crate::chunk::Chunk::empty(cx, cz)));
            }
        }
        let stone = shared.registry.default_state("minecraft:stone").unwrap();
        for x in -8..=8 {
            for z in -8..=8 {
                world.set(x, 63, z, stone).unwrap();
            }
        }
        Self { shared, world }
    }

    pub fn items(&self) -> &'static crate::items::Items {
        &self.shared.items
    }

    pub fn set(&mut self, x: i32, y: i32, z: i32, block: &str) {
        let state = self.shared.registry.default_state(block).unwrap();
        self.world.set(x, y, z, state).unwrap();
    }

    pub fn build_cell(&mut self, cx: i32, cz: i32) {
        for (dx, dz) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
            for y in [64, 65] {
                self.set(cx + dx, y, cz + dz, "minecraft:stone");
            }
        }
    }

    pub fn mob_world<'a>(
        &'a self,
        others: &'a [crate::mobs::Seen],
        game_time: i64,
        day_time: i64,
    ) -> MobWorld<'a> {
        let s = self.shared;
        MobWorld {
            mob_maps: horizon_client::neoforge_mob_maps::NeoForgeMobMaps::vanilla(),
            goal_host: None,
            teams: Default::default(),
            professions: crate::mobs::villager::profession_table(),
            loop_context: crate::test_resources::server_loop_context(),
            world: &self.world,
            registry: s.registry,
            facts: &s.facts,
            fluid_tables: &s.fluids,
            attributes: &s.attributes,
            movement: &s.movement,
            climbing: &s.climbing,
            collision: &s.collision,
            suffocation: &s.suffocation,
            data: &s.data,
            player: None,
            player_identity: None,
            player_selection: None,
            controlling_player_movement: None,
            nearest_player: None,
            others,
            live_mobs: None,
            dragon: None,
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
            daylight: true,
            monsters_burn: false,
            entity_tags: None,
            game_time,
            day_time,
            raining: false,
            thundering: false,
            level: horizon_core::LevelKey::OVERWORLD,
            block_tags: &s.block_tags,
            landing: &s.landing,
            biomes: &s.biomes,
            behaviours: None,
            block_registries: None,
            enabled_features: None,
            api_level: None,
            mob_griefing: true,
            universal_anger: false,
            pvp: false,
            mob_drops: true,
            max_entity_cramming: 24,
            difficulty: crate::mobs::spawning::LocalDifficulty::new(2, game_time, 0, 0.0),
            dimension_type: horizon_world::dimension_type::DimensionFacts::overworld(),
            world_seed: 0,
            sea_level: 63,
            items: Some(&s.items),
            lid_openers: &s.lid_openers,
            mod_effects: None,
            mob_hooks: None,
            asks_animal_tame: false,
            asks_living_destroy_block: false,
            asks_baby_spawn: false,
            asks_is_ladder: false,
            border: None,
            section_writer: None,
        }
    }

    pub fn damage_level<'a>(&'a self, lent: &'a mut crate::health::LentLevel) -> DamageLevel<'a> {
        DamageLevel::lent(
            &self.world,
            self.shared.registry,
            lent,
            Some(&self.shared.items),
            None,
            &crate::health::DamageHooks::NONE,
        )
    }
}

pub(crate) fn villager(id: u32, pos: Vec3) -> Mob {
    let mut kind = (*crate::mobs::sensor_scan_tests::kind()).clone();
    kind.id = "minecraft:villager".into();
    kind.species = Species::Villager;
    kind.width = 0.6;
    kind.height = 1.95;
    kind.eye_height = 1.62;
    let mut m = Mob::new(id, Arc::new(kind), pos, 0.0);
    m.on_ground = true;
    crate::mobs::villager::register(&mut m);
    m
}

#[test]
fn is_making_love_detects_running_make_love_inside_gate() {
    let mut m = villager(1, Vec3::new(0.5, 64.0, 0.5));
    init(&mut m, 1, 3_000, 1);
    assert!(!is_making_love(&m), "idle villager is not making love");

    let set_flags = |m: &mut Mob, gate_running: bool, make_love_running: bool| {
        let b = brain_mut(m);
        let mut found = false;
        for entry in &mut b.list {
            if let B::Gate(g) = &mut entry.b {
                for (kid, _, _) in &mut g.kids {
                    if let B::MakeLove { t, .. } = kid {
                        g.running = gate_running;
                        t.running = make_love_running;
                        found = true;
                    }
                }
            }
        }
        assert!(
            found,
            "adult villager brain must contain B::MakeLove inside B::Gate"
        );
    };

    set_flags(&mut m, true, false);
    assert!(
        !is_making_love(&m),
        "running gate with idle MakeLove must report false"
    );

    set_flags(&mut m, false, true);
    assert!(
        !is_making_love(&m),
        "stopped gate with running MakeLove must report false"
    );

    set_flags(&mut m, true, true);
    assert!(
        is_making_love(&m),
        "running MakeLove inside running Gate must report true"
    );

    set_flags(&mut m, true, false);
    assert!(
        !is_making_love(&m),
        "stops reporting once MakeLove finishes"
    );
}
