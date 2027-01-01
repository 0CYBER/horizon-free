use super::*;
use horizon_core::nbt::{Compound, JavaString, Tag};

fn probe_registry() -> horizon_world::registry::BlockRegistry {
    let state = |name: &str| {
        let mut map = Compound::new();
        map.insert(JavaString::from("id"), Tag::String(name.into()));
        Tag::Compound(map)
    };
    horizon_world::registry::BlockRegistry::from_nbt(&Tag::compound([
        ("DataVersion", Tag::Int(horizon_world::DATA_VERSION)),
        (
            "states",
            Tag::List(
                [
                    state("minecraft:air"),
                    state("minecraft:stone"),
                    state("minecraft:lava_cauldron"),
                ]
                .into(),
            ),
        ),
        (
            "defaults",
            Tag::compound([
                ("minecraft:air", Tag::Int(0)),
                ("minecraft:stone", Tag::Int(1)),
                ("minecraft:lava_cauldron", Tag::Int(2)),
            ]),
        ),
    ]))
    .unwrap()
}

fn probe_world(registry: &horizon_world::registry::BlockRegistry) -> World {
    let mut world = World::new(registry.default_state("minecraft:air").unwrap(), 3);
    world.chunks.insert(
        (0, 0),
        std::sync::Arc::new(crate::chunk::Chunk::empty(0, 0)),
    );
    world
        .set(
            0,
            64,
            0,
            registry.default_state("minecraft:lava_cauldron").unwrap(),
        )
        .unwrap();
    world
}

/// Facts for `probe_registry`'s states, in its order, so the contact bits
/// lava_cauldron_contacts reads off them match the registry's ids.
fn probe_facts() -> BlockFacts {
    use std::sync::Arc;
    let sound: Arc<str> = Arc::from("");
    let template = crate::blocks::StateFacts {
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
    };
    BlockFacts {
        states: [
            "minecraft:air",
            "minecraft:stone",
            "minecraft:lava_cauldron",
        ]
        .into_iter()
        .map(|name| {
            let mut state = template.clone();
            state.name = Arc::from(name);
            state.item = Arc::from(name);
            state.pick_item = Arc::from(name);
            state
        })
        .collect(),
        contacts: Default::default(),
        air: horizon_world::registry::BlockStateId(0),
        woods: Default::default(),
        sign_texts: Default::default(),
        experience: Default::default(),
    }
}

fn entity_box(center_x: f64, feet_y: f64, center_z: f64, w: f64, h: f64) -> Aabb {
    Aabb::new(
        Vec3::new(center_x - w / 2.0, feet_y, center_z - w / 2.0),
        Vec3::new(center_x + w / 2.0, feet_y + h, center_z + w / 2.0),
    )
}

#[test]
fn probe_chicken_positions() {
    let registry = probe_registry();
    let facts = probe_facts();
    let world = probe_world(&registry);
    let chicken = |cx: f64, fy: f64, cz: f64| entity_box(cx, fy, cz, 0.3, 0.7);
    let cases = [
        ("golem inside", entity_box(0.5, 64.0, 0.5, 1.4, 2.7), 1),
        ("chicken inside", chicken(0.5, 64.25, 0.5), 1),
        ("chicken at bottom", chicken(0.5, 64.0, 0.5), 1),
        ("chicken on top", chicken(0.5, 65.0, 0.5), 0),
        ("chicken above", chicken(0.5, 65.5, 0.5), 0),
        ("touching east", chicken(1.15, 64.0, 0.5), 0),
        ("overlapping east", chicken(1.14, 64.0, 0.5), 1),
        ("outside east", chicken(1.20, 64.0, 0.5), 0),
        ("touching west", chicken(-0.15, 64.0, 0.5), 0),
        ("item inside", entity_box(0.5, 64.5, 0.5, 0.25, 0.25), 1),
    ];
    for (name, bounds, expected) in cases {
        // Pin the standalone scan still used by swept vehicle checks.
        assert_eq!(
            lava_cauldron_contacts(
                &world,
                &facts,
                bounds,
                crate::block_contact::contacts_around(&world, &facts, bounds),
            ),
            expected,
            "{name}"
        );
        // The item walk's cauldron count for `bounds` at rest: blocks in the
        // deflated range passing the shape test.
        let epsilon = f64::from(1e-5_f32);
        let candidates = bounds.deflate(Vec3::new(epsilon, epsilon, epsilon));
        let (lo, hi) = (candidates.min_position(), candidates.max_position());
        let mut contacts = 0;
        for x in lo.x.floor_i32()..=hi.x.floor_i32() {
            for y in lo.y.floor_i32()..=hi.y.floor_i32() {
                for z in lo.z.floor_i32()..=hi.z.floor_i32() {
                    if registry
                        .state(world.block(x, y, z))
                        .is_some_and(|s| s.name == "minecraft:lava_cauldron")
                        && touches_lava_cauldron(BlockPos::new(x, y, z), bounds, Vec3::ZERO)
                    {
                        contacts += 1;
                    }
                }
            }
        }
        assert_eq!(contacts, expected, "{name}");
    }
}
