use super::*;
use crate::mobs::world::with_built_test_world;

/// `TransportItemsBetweenContainers.targetHasNotChanged` compares the
/// block entity, not the block state: a copper golem keeps its target
/// through a state change that retains the block entity (waterlogging,
/// a copper chest's weathering step) and drops it once the block entity
/// is replaced or gone.
#[test]
#[ignore = "daily"]
fn a_target_survives_its_chests_state_change_but_not_its_replacement() {
    let kept = std::cell::Cell::new(None);
    let stale = std::cell::Cell::new(None);
    let dry = std::cell::Cell::new(None);
    let build = |world: &mut crate::world::World,
                 registry: &horizon_world::registry::BlockRegistry| {
        world.chunks.insert(
            (0, 0),
            std::sync::Arc::new(crate::chunk::Chunk::empty(0, 0)),
        );
        let dry_state = registry.default_state("minecraft:copper_chest").unwrap();
        let mut wet_state = registry.state(dry_state).unwrap().clone();
        wet_state
            .properties
            .insert("waterlogged".to_owned(), "true".to_owned());
        let wet = registry.resolve(&wet_state).unwrap();
        // (0, 64, 0): the chest the target was picked at, waterlogged
        // since — a new block state id over the same block entity.
        world.set(0, 64, 0, wet).unwrap();
        world
            .block_entities
            .insert((0, 64, 0), BlockEntity::Chest(vec![None; 27]));
        kept.set(world.block_entities.generation(&(0, 64, 0)));
        // (2, 64, 0): a chest whose block entity was replaced after the
        // pick, so the generation recorded then is stale.
        world.set(2, 64, 0, dry_state).unwrap();
        world
            .block_entities
            .insert((2, 64, 0), BlockEntity::Chest(vec![None; 27]));
        stale.set(world.block_entities.generation(&(2, 64, 0)));
        world
            .block_entities
            .replace((2, 64, 0), BlockEntity::Chest(vec![None; 27]));
        // (4, 64, 0): a chest block with no block entity at all.
        world.set(4, 64, 0, dry_state).unwrap();
        dry.set(Some(dry_state));
    };
    assert!(
        with_built_test_world(&[], build, |w, _| {
            let dry = dry.get().unwrap();
            // The scenario: the block at the target's position is not
            // the state the target was picked with.
            assert_ne!(w.world.block(0, 64, 0), dry);
            let target = |pos, generation| Target {
                pos,
                name: "minecraft:copper_chest".to_owned(),
                state: dry,
                generation,
            };
            assert!(
                target_unchanged(w, &target([0, 64, 0], kept.get())),
                "a state change that keeps the block entity keeps the target"
            );
            assert!(
                !target_unchanged(w, &target([2, 64, 0], stale.get())),
                "a replaced block entity drops the target"
            );
            assert!(
                !target_unchanged(w, &target([4, 64, 0], kept.get())),
                "a position with no block entity drops the target"
            );
        }),
        "vanilla data is missing"
    );
}

use std::sync::Arc;

/// A cat at `(0.5, 65, 0.5)` -- on the chest at `(0, 64, 0)` -- in (or
/// out of) the sitting pose, as other mobs see it this tick.
fn cat(sitting_pose: bool) -> crate::mobs::Seen {
    let mut kind = crate::mobs::sensor_scan_tests::kind();
    let k = Arc::make_mut(&mut kind);
    k.id = "minecraft:cat".into();
    k.species = crate::mobs::Species::Cat;
    let mut m = Mob::new(9, kind, Vec3::new(0.5, 65.0, 0.5), 0.0);
    m.extra.sitting_pose = sitting_pose;
    let mut seen = m.seen(None, &crate::items::Items::empty());
    seen.bounds = Aabb::new(Vec3::new(0.2, 65.0, 0.2), Vec3::new(0.8, 65.6, 0.8));
    seen
}

/// `ChestBlock.isChestBlockedAt`: a cat in the sitting pose on the chest
/// leaves no container for the golem to target; a standing cat does not.
#[test]
#[ignore = "daily"]
fn a_sitting_cat_leaves_no_container_for_the_golem() {
    fn chest_at(
        world: &mut crate::world::World,
        registry: &horizon_world::registry::BlockRegistry,
    ) {
        let chest = registry.default_state("minecraft:chest").unwrap();
        world
            .chunks
            .insert((0, 0), Arc::new(crate::chunk::Chunk::empty(0, 0)));
        world.set(0, 64, 0, chest).unwrap();
    }
    let mut sitting = None;
    if !with_built_test_world(&[cat(true)], chest_at, |w, _| {
        sitting = Some((blocked(w, [0, 64, 0]), container(w, [0, 64, 0])));
    }) {
        eprintln!("skipped: no extracted vanilla data");
        return;
    }
    assert_eq!(
        sitting,
        Some((true, None)),
        "the sitting cat blocks the chest"
    );

    let mut standing = None;
    if !with_built_test_world(&[cat(false)], chest_at, |w, _| {
        standing = Some((blocked(w, [0, 64, 0]), container(w, [0, 64, 0])));
    }) {
        eprintln!("skipped: no extracted vanilla data");
        return;
    }
    assert_eq!(
        standing,
        Some((false, Some(vec![[0, 64, 0]]))),
        "a standing cat blocks nothing"
    );
}

struct TransportResources {
    facts: crate::blocks::BlockFacts,
    collision: Arc<horizon_world::block_collision::BlockCollisionRegistry>,
    suffocation: horizon_world::suffocation::SuffocationRegistry,
    fluids: crate::motion::FluidResources,
    attributes: Arc<horizon_world::attributes::entity::Catalog>,
    movement: horizon_world::movement_properties::BoundMovementProperties,
    landing: horizon_world::block_landing::BlockLandingRegistry,
    climbing: horizon_world::climbing::ClimbingRegistry,
    data: crate::mobs::MobData,
    biomes: crate::biome::Biomes,
    block_tags: std::collections::HashMap<String, std::collections::HashSet<String>>,
    lid_openers: std::collections::HashMap<(i32, i32, i32), i32>,
}

struct TransportHarness {
    registry: &'static horizon_world::registry::BlockRegistry,
    res: &'static TransportResources,
    world: crate::world::World,
    air: horizon_world::registry::BlockStateId,
    copper_left: horizon_world::registry::BlockStateId,
    copper_right: horizon_world::registry::BlockStateId,
    chest_left: horizon_world::registry::BlockStateId,
    chest_right: horizon_world::registry::BlockStateId,
    barrel: horizon_world::registry::BlockStateId,
    hopper: horizon_world::registry::BlockStateId,
}

impl TransportHarness {
    fn new() -> Self {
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
        use std::sync::OnceLock;

        let chest_state = |id: &str, kind: &str| {
            Tag::compound([
                ("id", Tag::String(id.into())),
                (
                    "properties",
                    Tag::compound([
                        ("facing", Tag::String("north".into())),
                        ("type", Tag::String(kind.into())),
                    ]),
                ),
            ])
        };
        let specs: Vec<(&str, Tag, bool)> = vec![
            (
                "minecraft:air",
                Tag::compound([("id", Tag::String("minecraft:air".into()))]),
                false,
            ),
            (
                "minecraft:copper_chest",
                chest_state("minecraft:copper_chest", "single"),
                true,
            ),
            (
                "minecraft:copper_chest",
                chest_state("minecraft:copper_chest", "left"),
                true,
            ),
            (
                "minecraft:copper_chest",
                chest_state("minecraft:copper_chest", "right"),
                true,
            ),
            (
                "minecraft:chest",
                chest_state("minecraft:chest", "single"),
                true,
            ),
            (
                "minecraft:chest",
                chest_state("minecraft:chest", "left"),
                true,
            ),
            (
                "minecraft:chest",
                chest_state("minecraft:chest", "right"),
                true,
            ),
            (
                "minecraft:barrel",
                Tag::compound([("id", Tag::String("minecraft:barrel".into()))]),
                true,
            ),
            (
                "minecraft:hopper",
                Tag::compound([("id", Tag::String("minecraft:hopper".into()))]),
                true,
            ),
        ];
        let states: Vec<Tag> = specs.iter().map(|(_, t, _)| t.clone()).collect();

        static REGISTRY: OnceLock<BlockRegistry> = OnceLock::new();
        let registry = REGISTRY.get_or_init(|| {
            BlockRegistry::from_nbt(&Tag::compound([
                ("DataVersion", Tag::Int(horizon_world::DATA_VERSION)),
                ("states", Tag::List(states.clone())),
                (
                    "defaults",
                    Tag::compound([
                        ("minecraft:air", Tag::Int(0)),
                        ("minecraft:copper_chest", Tag::Int(1)),
                        ("minecraft:chest", Tag::Int(4)),
                        ("minecraft:barrel", Tag::Int(7)),
                        ("minecraft:hopper", Tag::Int(8)),
                    ]),
                ),
            ]))
            .unwrap()
        });

        static RESOURCES: OnceLock<TransportResources> = OnceLock::new();
        let res = RESOURCES.get_or_init(|| {
            let sound: Arc<str> = Arc::from("");
            let fact_states = specs
                .iter()
                .map(|(name, _, solid)| crate::blocks::StateFacts {
                    name: Arc::from(*name),
                    emission: 0,
                    dynamic_light: false,
                    dampening: 0,
                    skylight_down: !*solid,
                    shape_occlusion: false,
                    can_occlude: false,
                    solid_render: *solid,
                    hardness: 0.0,
                    requires_tool: false,
                    replaceable: !*solid,
                    random_ticks: false,
                    block_entity: *solid,
                    render_shape: crate::blocks::RenderShape::Model,
                    destroy_overlay: false,
                    full_collision: *solid,
                    friction: 0.6,
                    explosion_resistance: 0.0,
                    item: Arc::from(*name),
                    pick_item: Arc::from(*name),
                    sounds: crate::blocks::Sounds {
                        volume: 1.0,
                        pitch: 1.0,
                        break_sound: sound.clone(),
                        step: sound.clone(),
                        place: sound.clone(),
                        hit: sound.clone(),
                        fall: sound.clone(),
                    },
                    fluid: crate::blocks::Fluid::None,
                    fluid_level: 0,
                    fluid_falling: false,
                    waterlogged: false,
                    random_offset: false,
                    outline_offset: false,
                    spawn_terrain_particles: true,
                    legacy_solid: *solid,
                    sturdy_full: 0,
                    classes: if matches!(*name, "minecraft:copper_chest" | "minecraft:chest") {
                        Arc::from([Arc::from("ChestBlock")])
                    } else {
                        Arc::from([])
                    },
                    outline: Arc::from([]),
                    outline_edges: Arc::from([]),
                    map_color: 0,
                })
                .collect();
            let facts = crate::blocks::BlockFacts {
                states: fact_states,
                air: BlockStateId(0),
                woods: Default::default(),
                sign_texts: Default::default(),
                experience: Default::default(),
                contacts: Default::default(),
            };

            let encode_shape = |shape: &VoxelShape| {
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
                    vec![1u8]
                };
                Tag::compound([
                    ("occupied", Tag::ByteArray(occupied)),
                    ("cube", Tag::Byte(i8::from(shape.is_cube()))),
                    ("cube_axes", Tag::Byte(if shape.is_cube() { 7 } else { 0 })),
                    ("discrete_min", Tag::IntArray(min.to_vec())),
                    ("discrete_max", Tag::IntArray(max.to_vec())),
                    ("x", coords(Axis::X)),
                    ("y", coords(Axis::Y)),
                    ("z", coords(Axis::Z)),
                ])
            };
            let empty_shape = encode_shape(&VoxelShape::empty());
            let cube_shape = encode_shape(&VoxelShape::from_cube([1, 1, 1], &[true]).unwrap());
            let cached_shapes: Vec<i32> = specs.iter().map(|(_, _, s)| i32::from(*s)).collect();
            let collision = Arc::new(
                BlockCollisionRegistry::new(Arc::new(
                    CachedCollisionRegistry::from_nbt(
                        &Tag::compound([
                            ("DataVersion", Tag::Int(horizon_world::DATA_VERSION)),
                            ("states", Tag::List(states.clone())),
                            ("shapes", Tag::List(vec![empty_shape, cube_shape])),
                            ("cached_shapes", Tag::IntArray(cached_shapes)),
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
            let block_move = || {
                Tag::compound([
                    ("friction", float(0.6)),
                    ("speedFactor", float(1.0)),
                    ("jumpFactor", float(1.0)),
                    ("bounceRestitution", float(0.0)),
                    ("fallDistanceReduction", float(0.0)),
                    ("fenceGate", Tag::Byte(0)),
                ])
            };
            let block_names = [
                "minecraft:air",
                "minecraft:copper_chest",
                "minecraft:chest",
                "minecraft:barrel",
                "minecraft:hopper",
            ];
            let properties = MovementProperties::from_nbt(
                &Tag::compound([
                    ("DataVersion", Tag::Int(horizon_world::DATA_VERSION)),
                    ("states", Tag::List(states)),
                    (
                        "blocks",
                        Tag::compound(block_names.iter().map(|n| (*n, block_move()))),
                    ),
                ]),
                registry,
            )
            .unwrap();
            let movement = properties.bind(&Default::default()).unwrap();
            let landing = BlockLandingRegistry::new(
                &properties,
                &BTreeMap::from_iter(block_names.iter().map(|n| {
                    (
                        (*n).to_owned(),
                        LandingDefinition {
                            fall: FallDefinition::Default,
                            shelf_mushroom_bounce: false,
                        },
                    )
                })),
            )
            .unwrap();
            let data = crate::mobs::MobData::fallback(&facts);
            static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
            let root = std::env::temp_dir().join(format!(
                "horizon-transport-items-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            ));
            std::fs::create_dir_all(root.join("data/minecraft/worldgen/biome")).unwrap();
            let biomes = crate::biome::Biomes::load_for_server(
                &horizon_assets::resource_source::ResourceRoot::directory(root.clone()),
            )
            .unwrap();
            std::fs::remove_dir_all(&root).unwrap();
            let mut block_tags = HashMap::new();
            block_tags.insert(
                "minecraft:copper_chests".to_owned(),
                HashSet::from(["minecraft:copper_chest".to_owned()]),
            );
            let no_climbing = BTreeSet::new();
            let climbing = horizon_world::climbing::ClimbingRegistry::new(
                registry,
                &no_climbing,
                &no_climbing,
                &no_climbing,
            )
            .unwrap();
            TransportResources {
                facts,
                collision,
                suffocation,
                fluids,
                attributes,
                movement,
                landing,
                climbing,
                data,
                biomes,
                block_tags,
                lid_openers: HashMap::new(),
            }
        });

        let mut world = crate::world::World::new(BlockStateId(0), 0);
        world
            .chunks
            .insert((0, 0), Arc::new(crate::chunk::Chunk::empty(0, 0)));
        Self {
            registry,
            res,
            world,
            air: BlockStateId(0),
            copper_left: BlockStateId(2),
            copper_right: BlockStateId(3),
            chest_left: BlockStateId(5),
            chest_right: BlockStateId(6),
            barrel: BlockStateId(7),
            hopper: BlockStateId(8),
        }
    }

    fn mob_world(&self, game_time: i64) -> MobWorld<'_> {
        let r = self.res;
        MobWorld {
            mob_maps: crate::neoforge_mob_maps::NeoForgeMobMaps::vanilla(),
            goal_host: None,
            teams: Default::default(),
            professions: crate::mobs::villager::profession_table(),
            loop_context: crate::test_resources::server_loop_context(),
            world: &self.world,
            registry: self.registry,
            facts: &r.facts,
            fluid_tables: &r.fluids,
            attributes: &r.attributes,
            movement: &r.movement,
            climbing: &r.climbing,
            collision: &r.collision,
            suffocation: &r.suffocation,
            data: &r.data,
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
            game_time,
            day_time: 1000,
            raining: false,
            thundering: false,
            level: horizon_core::LevelKey::OVERWORLD,
            block_tags: &r.block_tags,
            landing: &r.landing,
            biomes: &r.biomes,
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
            lid_openers: &r.lid_openers,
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

    fn start_interaction(&mut self, golem: &mut Mob, left: [i32; 3]) -> Transport {
        let mut transport = Transport::default();

        // Tick 1: find_target selects `left` (closer than `right`).
        self.step(&mut transport, golem, 1);
        assert_eq!(transport.target.as_ref().map(|t| t.pos), Some(left));

        // Ticks 2..=31: reach `left` and run 30 interaction ticks.
        for t in 2..=31 {
            self.step(&mut transport, golem, t);
        }
        assert_eq!(transport.state, State::Interacting);
        transport
    }

    fn step(&mut self, transport: &mut Transport, golem: &mut Mob, now: i64) -> Vec<MobEvent> {
        let mut events = Vec::new();
        let mut test_level = crate::health::TestLevel::new(now);
        {
            let w = self.mob_world(now);
            let mut level = test_level.level();
            let mut cx = Bx {
                w: &w,
                level: &mut level,
                events: &mut events,
                now,
            };
            transport.tick(golem, &mut cx);
        }
        // Apply chest slot writes exactly as the host does (only to chest blocks).
        for event in &events {
            if let MobEvent::ChestSlot { chest, slot, stack } = event
                && is_chest_facts(
                    &self.res.facts,
                    self.world.block(chest[0], chest[1], chest[2]),
                )
                && let Some(BlockEntity::Chest(items)) = self
                    .world
                    .block_entities
                    .get_mut(&(chest[0], chest[1], chest[2]))
                && let Some(cell) = items.get_mut(*slot)
            {
                *cell = stack.clone();
            }
        }
        events
    }

    fn count_in_be(&self, pos: [i32; 3], item: &str) -> u32 {
        match self.world.block_entities.get(&(pos[0], pos[1], pos[2])) {
            Some(BlockEntity::Chest(items)) => items
                .iter()
                .flatten()
                .filter(|s| s.item.as_ref() == item)
                .map(|s| s.count)
                .sum(),
            _ => 0,
        }
    }
}

fn copper_golem_kind() -> Arc<crate::mobs::MobType> {
    let mut kind = crate::mobs::sensor_scan_tests::kind();
    let k = Arc::make_mut(&mut kind);
    k.id = "minecraft:copper_golem".into();
    k.species = crate::mobs::Species::CopperGolem;
    k.width = 0.49;
    k.height = 0.98;
    kind
}

fn copper_golem_at(pos: Vec3) -> Mob {
    let mut m = Mob::new(1, copper_golem_kind(), pos, 0.0);
    super::super::animal_brain::init(&mut m, 1);
    m
}

#[test]
fn breaking_right_half_mid_pickup_does_not_duplicate_item() {
    let mut h = TransportHarness::new();
    // Facing north: left half at (0, 64, 0) connects east to right half at (1, 64, 0).
    let left = [0, 64, 0];
    let right = [1, 64, 0];
    h.world
        .set(left[0], left[1], left[2], h.copper_left)
        .unwrap();
    h.world
        .set(right[0], right[1], right[2], h.copper_right)
        .unwrap();
    let mut left_slots = vec![None; 27];
    left_slots[0] = Some(ItemStack::new("minecraft:diamond", 1));
    h.world
        .block_entities
        .insert((left[0], left[1], left[2]), BlockEntity::Chest(left_slots));
    h.world.block_entities.insert(
        (right[0], right[1], right[2]),
        BlockEntity::Chest(vec![None; 27]),
    );

    let mut golem = copper_golem_at(Vec3::new(0.5, 64.0, 1.3));
    let mut transport = h.start_interaction(&mut golem, left);
    assert_eq!(transport.ticks, 30);

    // Break the right half mid-interaction.
    h.world.set(right[0], right[1], right[2], h.air).unwrap();
    h.world
        .block_entities
        .remove(&(right[0], right[1], right[2]));

    // Finish the remaining 30 interaction ticks.
    for t in 32..=61 {
        h.step(&mut transport, &mut golem, t);
    }

    let in_hand = held(&golem)
        .filter(|s| s.item.as_ref() == "minecraft:diamond")
        .map_or(0, |s| s.count);
    let in_left = h.count_in_be(left, "minecraft:diamond");
    let in_right = h.count_in_be(right, "minecraft:diamond");
    assert_eq!(
        in_hand + in_left + in_right,
        1,
        "item must not duplicate when right half breaks mid-pickup (hand={in_hand}, left={in_left}, right={in_right})"
    );
    assert_eq!(
        in_hand, 1,
        "golem should cleanly pick up from the remaining left half"
    );
    assert_eq!(in_left, 0, "left half slot must be cleared when picked up");
}

#[test]
fn breaking_right_half_mid_put_down_does_not_lose_carried_item() {
    let mut h = TransportHarness::new();
    let left = [0, 64, 0];
    let right = [1, 64, 0];
    h.world
        .set(left[0], left[1], left[2], h.chest_left)
        .unwrap();
    h.world
        .set(right[0], right[1], right[2], h.chest_right)
        .unwrap();
    h.world.block_entities.insert(
        (left[0], left[1], left[2]),
        BlockEntity::Chest(vec![None; 27]),
    );
    h.world.block_entities.insert(
        (right[0], right[1], right[2]),
        BlockEntity::Chest(vec![None; 27]),
    );

    let mut golem = copper_golem_at(Vec3::new(0.5, 64.0, 1.3));
    set_held(&mut golem, Some(ItemStack::new("minecraft:diamond", 5)));
    let mut transport = h.start_interaction(&mut golem, left);
    assert_eq!(transport.ticks, 30);

    // Break the right half mid-interaction.
    h.world.set(right[0], right[1], right[2], h.air).unwrap();
    h.world
        .block_entities
        .remove(&(right[0], right[1], right[2]));

    for t in 32..=61 {
        h.step(&mut transport, &mut golem, t);
    }

    let in_hand = held(&golem)
        .filter(|s| s.item.as_ref() == "minecraft:diamond")
        .map_or(0, |s| s.count);
    let in_left = h.count_in_be(left, "minecraft:diamond");
    let in_right = h.count_in_be(right, "minecraft:diamond");
    assert_eq!(
        in_hand + in_left + in_right,
        5,
        "carried stack must not be deleted when right half breaks mid-put_down (hand={in_hand}, left={in_left}, right={in_right})"
    );
    assert_eq!(
        in_left, 5,
        "carried stack should be deposited into the remaining left half"
    );
    assert_eq!(in_hand, 0);
}

#[test]
fn replacing_right_half_with_non_chest_never_reads_or_writes_it() {
    // Pickup case: replace right half with a barrel containing emeralds.
    {
        let mut h = TransportHarness::new();
        let left = [0, 64, 0];
        let right = [1, 64, 0];
        h.world
            .set(left[0], left[1], left[2], h.copper_left)
            .unwrap();
        h.world
            .set(right[0], right[1], right[2], h.copper_right)
            .unwrap();
        h.world.block_entities.insert(
            (left[0], left[1], left[2]),
            BlockEntity::Chest(vec![None; 27]),
        );
        h.world.block_entities.insert(
            (right[0], right[1], right[2]),
            BlockEntity::Chest(vec![None; 27]),
        );

        let mut golem = copper_golem_at(Vec3::new(0.5, 64.0, 1.3));
        let mut transport = h.start_interaction(&mut golem, left);

        // Replace right half with a barrel holding 10 emeralds.
        h.world.set(right[0], right[1], right[2], h.barrel).unwrap();
        let mut barrel_slots = vec![None; 27];
        barrel_slots[0] = Some(ItemStack::new("minecraft:emerald", 10));
        h.world.block_entities.insert(
            (right[0], right[1], right[2]),
            BlockEntity::Chest(barrel_slots),
        );

        let mut touched_right = false;
        for t in 32..=61 {
            for ev in h.step(&mut transport, &mut golem, t) {
                if matches!(ev, MobEvent::ChestSlot { chest, .. } if chest == right) {
                    touched_right = true;
                }
            }
        }

        assert!(
            !touched_right,
            "golem must never write to a replaced non-chest block entity"
        );
        assert!(
            held(&golem).is_none(),
            "golem must never read items from a barrel at the old right half"
        );
        assert_eq!(h.count_in_be(right, "minecraft:emerald"), 10);
    }

    // Put-down case: replace right half with an empty hopper.
    {
        let mut h = TransportHarness::new();
        let left = [0, 64, 0];
        let right = [1, 64, 0];
        h.world
            .set(left[0], left[1], left[2], h.chest_left)
            .unwrap();
        h.world
            .set(right[0], right[1], right[2], h.chest_right)
            .unwrap();
        h.world.block_entities.insert(
            (left[0], left[1], left[2]),
            BlockEntity::Chest(vec![None; 27]),
        );
        h.world.block_entities.insert(
            (right[0], right[1], right[2]),
            BlockEntity::Chest(vec![None; 27]),
        );

        let mut golem = copper_golem_at(Vec3::new(0.5, 64.0, 1.3));
        set_held(&mut golem, Some(ItemStack::new("minecraft:gold_ingot", 4)));
        let mut transport = h.start_interaction(&mut golem, left);

        // Replace right half with an empty hopper.
        h.world.set(right[0], right[1], right[2], h.hopper).unwrap();
        h.world.block_entities.insert(
            (right[0], right[1], right[2]),
            BlockEntity::Chest(vec![None; 5]),
        );

        let mut touched_right = false;
        for t in 32..=61 {
            for ev in h.step(&mut transport, &mut golem, t) {
                if matches!(ev, MobEvent::ChestSlot { chest, .. } if chest == right) {
                    touched_right = true;
                }
            }
        }

        assert!(
            !touched_right,
            "golem must never emit ChestSlot for a replaced hopper"
        );
        assert_eq!(h.count_in_be(right, "minecraft:gold_ingot"), 0);
        assert_eq!(h.count_in_be(left, "minecraft:gold_ingot"), 4);
        assert!(held(&golem).is_none());
    }
}

#[test]
fn a_golem_loaded_with_an_item_in_hand_puts_it_in_a_chest() {
    use horizon_core::nbt::Tag;
    let mut h = TransportHarness::new();
    let left = [0, 64, 0];
    let right = [1, 64, 0];
    for (pos, state) in [(left, h.chest_left), (right, h.chest_right)] {
        h.world.set(pos[0], pos[1], pos[2], state).unwrap();
        h.world
            .block_entities
            .insert((pos[0], pos[1], pos[2]), BlockEntity::Chest(vec![None; 27]));
    }
    let saved = Tag::compound([
        ("id", Tag::String("minecraft:copper_golem".into())),
        (
            "Pos",
            Tag::List(
                [0.5_f64, 64.0, 1.3]
                    .map(|v| Tag::Double(v.to_bits()))
                    .into(),
            ),
        ),
        (
            "equipment",
            Tag::compound([(
                "mainhand",
                Tag::compound([
                    ("id", Tag::String("minecraft:diamond".into())),
                    ("count", Tag::Int(5)),
                ]),
            )]),
        ),
    ]);
    let types = [("minecraft:copper_golem".to_string(), copper_golem_kind())].into();
    let mut golem = crate::entity_nbt::mob_from_nbt(&saved, &types, 1, None).unwrap();
    super::super::animal_brain::init(&mut golem, 1);

    let mut transport = h.start_interaction(&mut golem, left);
    for t in 32..=61 {
        h.step(&mut transport, &mut golem, t);
    }
    // A double chest's slots start in its right half (`DoubleBlockCombiner`).
    assert_eq!(h.count_in_be(right, "minecraft:diamond"), 5);
    assert_eq!(golem.extra.main_hand_stack(), None);
}
