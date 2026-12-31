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

fn state_facts(name: &str, solid: bool, classes: &[&str]) -> crate::blocks::StateFacts {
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
        spawn_terrain_particles: true,
        legacy_solid: solid,
        sturdy_full: if solid { 0x3f } else { 0 },
        classes: classes.iter().map(|c| Arc::from(*c)).collect(),
        outline: Arc::from([]),
        outline_edges: Arc::from([]),
        map_color: 0,
    }
}

struct Shared {
    registry: &'static BlockRegistry,
    facts: crate::blocks::BlockFacts,
    collision: Arc<BlockCollisionRegistry>,
    suffocation: horizon_world::suffocation::SuffocationRegistry,
    fluids: crate::motion::FluidResources,
    attributes: Arc<horizon_world::attributes::entity::Catalog>,
    movement: horizon_world::movement_properties::BoundMovementProperties,
    landing: BlockLandingRegistry,
    data: crate::mobs::MobData,
    biomes: crate::biome::Biomes,
    block_tags: HashMap<String, HashSet<String>>,
    climbing: horizon_world::climbing::ClimbingRegistry,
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
            Tag::compound([("id", Tag::String("minecraft:composter".into()))]),
            Tag::compound([("id", Tag::String("minecraft:farmland".into()))]),
            Tag::compound([
                ("id", Tag::String("minecraft:wheat".into())),
                (
                    "properties",
                    Tag::compound([("age", Tag::String("0".into()))]),
                ),
            ]),
            Tag::compound([("id", Tag::String("minecraft:grass_block".into()))]),
        ];
        let defaults = Tag::compound([
            ("minecraft:air", Tag::Int(0)),
            ("minecraft:stone", Tag::Int(1)),
            ("minecraft:lectern", Tag::Int(2)),
            ("minecraft:red_bed", Tag::Int(3)),
            ("minecraft:composter", Tag::Int(4)),
            ("minecraft:farmland", Tag::Int(5)),
            ("minecraft:wheat", Tag::Int(6)),
            ("minecraft:grass_block", Tag::Int(7)),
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
                state_facts("minecraft:air", false, &[]),
                state_facts("minecraft:stone", true, &[]),
                state_facts("minecraft:lectern", true, &[]),
                state_facts(
                    "minecraft:red_bed",
                    false,
                    &["BedBlock", "AbstractBedBlock"],
                ),
                state_facts("minecraft:composter", true, &[]),
                state_facts("minecraft:farmland", true, &["FarmlandBlock"]),
                state_facts("minecraft:wheat", false, &["CropBlock"]),
                state_facts("minecraft:grass_block", true, &[]),
            ]
            .into(),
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
                        ("cached_shapes", Tag::IntArray(vec![0, 1, 1, 0, 1, 1, 0, 1])),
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
                        ("minecraft:composter", block_props()),
                        ("minecraft:farmland", block_props()),
                        ("minecraft:wheat", block_props()),
                        ("minecraft:grass_block", block_props()),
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
                (
                    "minecraft:composter".to_owned(),
                    LandingDefinition {
                        fall: FallDefinition::Default,
                        shelf_mushroom_bounce: false,
                    },
                ),
                (
                    "minecraft:farmland".to_owned(),
                    LandingDefinition {
                        fall: FallDefinition::Default,
                        shelf_mushroom_bounce: false,
                    },
                ),
                (
                    "minecraft:wheat".to_owned(),
                    LandingDefinition {
                        fall: FallDefinition::Default,
                        shelf_mushroom_bounce: false,
                    },
                ),
                (
                    "minecraft:grass_block".to_owned(),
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
            block_tags: [
                "minecraft:villagers_can_sleep_on_bed",
                "minecraft:villager_babies_can_jump_on_bed",
            ]
            .map(|tag| {
                (
                    tag.to_owned(),
                    HashSet::from(["minecraft:red_bed".to_owned()]),
                )
            })
            .into(),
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

    /// The fixture's block facts with `block` as a mod's: its id `name` and its block classes.
    pub fn facts_as(&self, block: &str, name: &str, classes: &[&str]) -> crate::blocks::BlockFacts {
        let state = self.shared.registry.default_state(block).unwrap();
        let mut states = self.shared.facts.states.iter().cloned().collect::<Vec<_>>();
        states[state.0 as usize].name = name.into();
        states[state.0 as usize].classes = classes.iter().map(|c| Arc::from(*c)).collect();
        crate::blocks::BlockFacts {
            states: states.into(),
            air: self.shared.facts.air,
            woods: Default::default(),
            sign_texts: Default::default(),
            experience: Default::default(),
            contacts: Default::default(),
        }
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
            compact_tickets: None,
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

pub(crate) fn zombie(id: u32, pos: Vec3) -> Mob {
    let mut kind = (*crate::mobs::sensor_scan_tests::kind()).clone();
    kind.id = "minecraft:zombie".into();
    kind.species = Species::Zombie;
    kind.width = 0.6;
    kind.height = 1.95;
    kind.eye_height = 1.74;
    Mob::new(id, Arc::new(kind), pos, 0.0)
}

#[test]
fn panic_trigger_fires_golem_check_under_dab_despite_phase_offset() {
    let mut fx = Fixture::new();
    let mut lent = crate::health::LentLevel::take(&mut fx.world);

    let mut v = villager(1, Vec3::new(0.5, 64.0, 0.5));
    let z = zombie(2, Vec3::new(3.5, 64.0, 0.5));

    // Simulate DAB interval = 4 with `(game_time - v.age) % 4 != 0`: brain runs only on
    // ticks 3, 7, 11, ..., so `game_time % 100 == 0` is NEVER visited.
    let mut golem_check_ticks = Vec::new();
    for game_time in 1_i64..=350 {
        v.age = (game_time + 1) as u32;
        if !v.age.is_multiple_of(4) {
            continue;
        }
        assert_ne!(
            game_time % 100,
            0,
            "test setup must never tick on game_time % 100 == 0"
        );
        let others = [v.seen(None, fx.items()), z.seen(None, fx.items())];
        let w = fx.mob_world(&others, game_time, 6_000 + game_time);
        let mut events = Vec::new();
        let mut lr = fx.damage_level(&mut lent);
        tick(&mut v, &w, &mut lr, &mut events);
        if events
            .iter()
            .any(|e| matches!(e, MobEvent::GolemCheck { mob: 1, needed: 3 }))
        {
            golem_check_ticks.push(game_time);
        }
    }
    assert!(
        golem_check_ticks.len() >= 3,
        "B::PanicTrigger must emit GolemCheck across 100-tick boundaries under DAB interval 4, \
         got ticks {golem_check_ticks:?}"
    );

    // Without DAB (`delta == 1`), GolemCheck must still fire strictly on `game_time % 100 == 0`.
    let mut v_vanilla = villager(3, Vec3::new(0.5, 64.0, 0.5));
    let mut vanilla_ticks = Vec::new();
    for game_time in 1_i64..=350 {
        v_vanilla.age = game_time as u32;
        let others = [v_vanilla.seen(None, fx.items()), z.seen(None, fx.items())];
        let w = fx.mob_world(&others, game_time, 6_000 + game_time);
        let mut events = Vec::new();
        let mut lr = fx.damage_level(&mut lent);
        tick(&mut v_vanilla, &w, &mut lr, &mut events);
        if events
            .iter()
            .any(|e| matches!(e, MobEvent::GolemCheck { mob: 3, needed: 3 }))
        {
            vanilla_ticks.push(game_time);
        }
    }
    assert!(
        vanilla_ticks.len() >= 3 && vanilla_ticks.iter().all(|t| t % 100 == 0),
        "non-DAB ticks must fire strictly on game_time % 100 == 0, got {vanilla_ticks:?}"
    );
}

#[test]
fn memory_ttl_and_hostile_sensor_advance_by_real_elapsed_ticks_under_dab() {
    let mut fx = Fixture::new();
    let mut lent = crate::health::LentLevel::take(&mut fx.world);

    // 1) `golem_detected_recently` (599-tick TTL) must expire in 600 real ticks under DAB (interval = 4),
    //    without `sync()` stretching `golem_until`.
    let mut v = villager(1, Vec3::new(0.5, 64.0, 0.5));
    let w0 = fx.mob_world(&[], 100, 3_000);
    {
        let mut lr = fx.damage_level(&mut lent);
        tick(&mut v, &w0, &mut lr, &mut Vec::new());
    }
    golem_detected(&mut v, 100);
    assert_eq!(crate::mobs::villager::ext(&v).unwrap().golem_until, 700);

    for game_time in (104_i64..=696).step_by(4) {
        let w = fx.mob_world(&[], game_time, 3_000 + game_time);
        let mut lr = fx.damage_level(&mut lent);
        tick(&mut v, &w, &mut lr, &mut Vec::new());
        assert!(
            mem_ref(&v).unwrap().golem_detected_recently.present(),
            "golem memory must still be present at game_time {game_time}"
        );
        assert_eq!(
            crate::mobs::villager::ext(&v).unwrap().golem_until,
            700,
            "sync must not stretch golem_until under DAB at game_time {game_time}"
        );
    }
    let w_end = fx.mob_world(&[], 700, 3_700);
    {
        let mut lr = fx.damage_level(&mut lent);
        tick(&mut v, &w_end, &mut lr, &mut Vec::new());
    }
    assert!(
        !mem_ref(&v).unwrap().golem_detected_recently.present(),
        "golem_detected_recently must expire after 600 real ticks under DAB"
    );
    assert_eq!(crate::mobs::villager::ext(&v).unwrap().golem_until, 0);

    // 2) `sense_hostiles` must detect a nearby zombie within ~20-40 real ticks under DAB
    //    (both interval = 4 and interval = 20), not stretched to 80-400 ticks.
    let z = zombie(2, Vec3::new(3.5, 64.0, 0.5));
    for interval in [4_i64, 20_i64] {
        let mut v_sense = villager(10 + interval as u32, Vec3::new(0.5, 64.0, 0.5));
        let mut detected_at = None;
        for step_idx in 0_i64..=5 {
            let game_time = 1 + step_idx * interval;
            v_sense.age = game_time as u32;
            let others = [v_sense.seen(None, fx.items()), z.seen(None, fx.items())];
            let w = fx.mob_world(&others, game_time, 6_000 + game_time);
            let mut lr = fx.damage_level(&mut lent);
            tick(&mut v_sense, &w, &mut lr, &mut Vec::new());
            if mem_ref(&v_sense).is_some_and(|mm| mm.nearest_hostile.present()) {
                detected_at = Some(game_time);
                break;
            }
        }
        assert!(
            detected_at.is_some_and(|t| t <= 41),
            "sense_hostiles under DAB interval {interval} must detect zombie within 41 real ticks, \
             got {detected_at:?}"
        );
    }
}

#[test]
fn use_bonemeal_triggers_under_dab_even_when_age_is_never_divisible_by_ten() {
    let mut fx = Fixture::new();
    fx.set(0, 63, 0, "minecraft:farmland");
    fx.set(0, 64, 0, "minecraft:wheat");
    fx.set(1, 64, 0, "minecraft:composter");
    let mut lent = crate::health::LentLevel::take(&mut fx.world);

    let mut farmer = villager(1, Vec3::new(0.5, 64.0, 0.5));
    farmer.extra.profession = crate::mobs::villager::ProfessionState::from_id("minecraft:farmer");
    farmer.extra.home = Some([1, 64, 0]);
    crate::mobs::villager::ext_mut(&mut farmer).inventory =
        vec![crate::items::ItemStack::new("minecraft:bone_meal", 8)];

    // Step by DAB interval 4 starting at odd age (1, 5, 9, 13, ...): `m.age % 10` is NEVER 0.
    // `UseBonemeal` must still start across 10-tick boundaries and emit `MobEvent::Bonemeal`.
    let mut bonemealed = false;
    for step_idx in 0_i64..60 {
        let game_time = 1 + step_idx * 4;
        farmer.age = game_time as u32;
        assert_ne!(
            farmer.age % 10,
            0,
            "odd age sequence never hits age % 10 == 0"
        );
        let w = fx.mob_world(&[], game_time, 3_000 + game_time);
        let mut events = Vec::new();
        let mut lr = fx.damage_level(&mut lent);
        tick(&mut farmer, &w, &mut lr, &mut events);
        if events.iter().any(|e| {
            matches!(
                e,
                MobEvent::Bonemeal {
                    mob: 1,
                    pos: [0, 64, 0]
                }
            )
        }) {
            bonemealed = true;
            break;
        }
    }
    assert!(
        bonemealed,
        "farmer must use bonemeal under DAB interval 4 even when age % 10 != 0 on every AI tick"
    );
}

#[test]
fn golem_detected_written_while_brain_skipped_only_ages_since_write() {
    let mut fx = Fixture::new();
    let mut lent = crate::health::LentLevel::take(&mut fx.world);

    let mut v = villager(1, Vec3::new(0.5, 64.0, 0.5));
    {
        let w = fx.mob_world(&[], 100, 3_000);
        let mut lr = fx.damage_level(&mut lent);
        tick(&mut v, &w, &mut lr, &mut Vec::new());
    }
    // A memory that existed at t=100 must still age by the full 1000-tick skipped interval.
    mem(&mut v).potential_job_site.set_ttl([0, 64, 0], 500);

    // While the brain is skipped, a nearby golem summon at t=1000 writes TTL=599 (golem_until=1600).
    golem_detected(&mut v, 1_000);
    assert_eq!(crate::mobs::villager::ext(&v).unwrap().golem_until, 1_600);

    // Resuming at t=1100 has delta=1000, but golem_detected_recently only existed for 100 ticks.
    {
        let w = fx.mob_world(&[], 1_100, 4_000);
        let mut lr = fx.damage_level(&mut lent);
        tick(&mut v, &w, &mut lr, &mut Vec::new());
    }
    assert!(
        !mem_ref(&v).unwrap().potential_job_site.present(),
        "memories that existed before the skip still expire over the full delta"
    );
    assert!(
        mem_ref(&v).unwrap().golem_detected_recently.present(),
        "golem_detected written at t=1000 must stay alive when resuming at t=1100"
    );
    assert_eq!(mem_ref(&v).unwrap().golem_detected_recently.ttl(), 499);
    assert_eq!(crate::mobs::villager::ext(&v).unwrap().golem_until, 1_600);

    // Still present at t=1599 (TTL 0), then expires at t=1600.
    {
        let w = fx.mob_world(&[], 1_599, 4_499);
        let mut lr = fx.damage_level(&mut lent);
        tick(&mut v, &w, &mut lr, &mut Vec::new());
    }
    assert!(mem_ref(&v).unwrap().golem_detected_recently.present());
    assert_eq!(mem_ref(&v).unwrap().golem_detected_recently.ttl(), 0);
    assert_eq!(crate::mobs::villager::ext(&v).unwrap().golem_until, 1_600);

    {
        let w = fx.mob_world(&[], 1_600, 4_500);
        let mut lr = fx.damage_level(&mut lent);
        tick(&mut v, &w, &mut lr, &mut Vec::new());
    }
    assert!(!mem_ref(&v).unwrap().golem_detected_recently.present());
    assert_eq!(crate::mobs::villager::ext(&v).unwrap().golem_until, 0);
}

#[test]
fn sensor_timer_carries_overshoot_only_when_delta_exceeds_one() {
    let mut fx = Fixture::new();
    let mut lent = crate::health::LentLevel::take(&mut fx.world);

    let mut v = villager(1, Vec3::new(0.5, 64.0, 0.5));
    {
        let w = fx.mob_world(&[], 10, 3_000);
        let mut lr = fx.damage_level(&mut lent);
        tick(&mut v, &w, &mut lr, &mut Vec::new());
    }

    // 1) Vanilla `delta == 1`: a sensor initialized to 0 drops to -1 and resets to full rate (20).
    brain_mut(&mut v).sensors[0] = 0;
    {
        let w = fx.mob_world(&[], 11, 3_001);
        let mut lr = fx.damage_level(&mut lent);
        tick(&mut v, &w, &mut lr, &mut Vec::new());
    }
    assert_eq!(
        brain_mut(&mut v).sensors[0],
        SENSOR_RATES[0],
        "delta == 1 must keep vanilla's full-rate reset even when sensor started at 0"
    );

    // 2) DAB `delta > 1`: sensor at 1 with delta = 3 overshoots by 2 -> next period is 18.
    brain_mut(&mut v).sensors[0] = 1;
    {
        let w = fx.mob_world(&[], 14, 3_004);
        let mut lr = fx.damage_level(&mut lent);
        tick(&mut v, &w, &mut lr, &mut Vec::new());
    }
    assert_eq!(
        brain_mut(&mut v).sensors[0],
        18,
        "delta > 1 must carry the 2-tick overshoot into the next 20-tick period"
    );

    // 3) Overshoot >= rate wraps modulo rate and stays in 1..=rate.
    brain_mut(&mut v).sensors[0] = 1;
    {
        let w = fx.mob_world(&[], 39, 3_029);
        let mut lr = fx.damage_level(&mut lent);
        tick(&mut v, &w, &mut lr, &mut Vec::new());
    }
    assert_eq!(brain_mut(&mut v).sensors[0], 16);

    brain_mut(&mut v).sensors[0] = 1;
    {
        let w = fx.mob_world(&[], 60, 3_050);
        let mut lr = fx.damage_level(&mut lent);
        tick(&mut v, &w, &mut lr, &mut Vec::new());
    }
    assert_eq!(brain_mut(&mut v).sensors[0], SENSOR_RATES[0]);

    // 4) Over 140 ticks stepped by delta = 7 (not dividing 20), carrying overshoot keeps exact
    //    20-tick cadence (7 fires, landing back at full rate on tick 200).
    brain_mut(&mut v).sensors[0] = SENSOR_RATES[0];
    let mut fires = 0;
    for step in 1_i64..=20 {
        let now = 60 + step * 7;
        let before = brain_mut(&mut v).sensors[0];
        let w = fx.mob_world(&[], now, 3_000 + now);
        let mut lr = fx.damage_level(&mut lent);
        tick(&mut v, &w, &mut lr, &mut Vec::new());
        if before <= 7 {
            fires += 1;
        }
    }
    assert_eq!(
        fires, 7,
        "140 ticks at 20-tick sensor rate must fire 7 times"
    );
    assert_eq!(brain_mut(&mut v).sensors[0], SENSOR_RATES[0]);
}

/// `SleepInBed` asks `#villagers_can_sleep_on_bed`, whatever the bed's id says.
#[test]
fn a_villager_goes_to_sleep_in_a_bed_by_its_tag_not_its_id() {
    let mut fx = Fixture::new();
    fx.set(0, 64, 0, "minecraft:red_bed");
    for (name, tagged) in [("demo:cot", true), ("minecraft:straw_bed", false)] {
        let facts = fx.facts_as("minecraft:red_bed", name, &["AbstractBedBlock"]);
        let beds = tagged.then(|| name.to_owned());
        let tags = HashMap::from([(
            "minecraft:villagers_can_sleep_on_bed".to_owned(),
            HashSet::from_iter(beds),
        )]);
        let mut w = fx.mob_world(&[], 1_000, 13_000);
        w.facts = &facts;
        w.block_tags = &tags;
        let mut m = villager(1, Vec3::new(0.5, 64.0, 0.5));
        mem(&mut m).home.set([0, 64, 0]);
        let mut test_level = crate::health::TestLevel::new(11);
        let mut events = Vec::new();
        let mut cx = Bx {
            w: &w,
            level: &mut test_level.level(),
            events: &mut events,
            now: 1_000,
            delta: 1,
            refresh: false,
        };
        let mut sleep = B::SleepInBed {
            t: timed(60, 60),
            next_ok: 0,
        };
        assert_eq!(sleep.try_start(&mut m, &mut cx), tagged, "{name}");
        assert_eq!(crate::mobs::villager::sleeping(&m), tagged, "{name}");
    }
}
