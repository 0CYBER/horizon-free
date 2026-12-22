use super::*;
use horizon_core::geometry::{Axis, VoxelShape};
use std::{collections::BTreeSet, sync::Arc};
use {
    horizon_core::nbt::Tag,
    horizon_world::{collision::CachedCollisionRegistry, registry::BlockRegistry},
};
fn text(value: &str) -> Tag {
    Tag::String(value.into())
}
fn shape_tag(shape: &VoxelShape) -> Tag {
    let sizes = shape.sizes();
    let mut bits = Vec::new();
    for z in 0..sizes[2] {
        for y in 0..sizes[1] {
            for x in 0..sizes[0] {
                bits.push(u8::from(shape.is_full(x as i32, y as i32, z as i32)));
            }
        }
    }
    let (min, max) = shape.discrete_bounds();
    let mut fields = vec![
        ("occupied", Tag::ByteArray(bits)),
        ("cube", Tag::Byte(i8::from(shape.is_cube()))),
        (
            "cube_axes",
            Tag::Byte(
                shape
                    .cube_coordinate_axes()
                    .iter()
                    .enumerate()
                    .fold(0, |mask, (i, on)| mask | (i8::from(*on) << i)),
            ),
        ),
        ("discrete_min", Tag::IntArray(min.to_vec())),
        ("discrete_max", Tag::IntArray(max.to_vec())),
    ];
    for (axis, name) in [(Axis::X, "x"), (Axis::Y, "y"), (Axis::Z, "z")] {
        fields.push((
            name,
            Tag::LongArray(
                shape
                    .coordinates(axis)
                    .iter()
                    .map(|v| v.to_bits() as i64)
                    .collect(),
            ),
        ));
    }
    Tag::compound(fields)
}

const TNT: u32 = 20;
const HONEY: u32 = 21;
#[derive(Clone, Copy)]
struct Rules<'o> {
    mob_griefing: bool,
    owners: &'o dyn OwnerLookup,
    server: bool,
    border: Option<[f64; 4]>,
    /// The boxes a server tick is handed.
    targets: &'o [(crate::mobs::Who, Aabb)],
    /// Hand them only on the ticks that read them ([`reads_targets`]).
    skip_unread: bool,
}
const CLIENT: Rules<'static> = Rules {
    mob_griefing: true,
    owners: &(),
    server: false,
    border: None,
    targets: &[],
    skip_unread: false,
};
fn run(cells: &[([i32; 3], u32)], ticks: usize, shared_fire: bool) -> Vec<Projectile> {
    run_with(cells, ticks, shared_fire, |_| {})
}
fn run_with(
    cells: &[([i32; 3], u32)],
    ticks: usize,
    shared_fire: bool,
    setup: impl FnOnce(&mut Projectile),
) -> Vec<Projectile> {
    run_in(cells, ticks, shared_fire, CLIENT, setup)
}
fn run_in(
    cells: &[([i32; 3], u32)],
    ticks: usize,
    shared_fire: bool,
    rules: Rules,
    setup: impl FnOnce(&mut Projectile),
) -> Vec<Projectile> {
    let mut definitions = vec![("air", None), ("stone", None)];
    for level in 0..16 {
        definitions.push(("water", Some(("level", level.to_string()))));
    }
    for drag in [false, true] {
        definitions.push(("bubble_column", Some(("drag", drag.to_string()))));
    }
    definitions.push(("tnt", None));
    definitions.push(("honey_block", None));
    let states: Vec<_> = definitions
        .iter()
        .map(|(name, property)| {
            let mut fields = vec![("id", text(&format!("minecraft:{name}")))];
            if let Some((key, value)) = property {
                fields.push(("properties", Tag::compound([(*key, text(value))])));
            }
            Tag::compound(fields)
        })
        .collect();
    let registry = BlockRegistry::from_nbt(&Tag::compound([
        ("DataVersion", Tag::Int(horizon_world::DATA_VERSION)),
        ("states", Tag::List(states.clone())),
        (
            "defaults",
            Tag::compound([
                ("minecraft:air", Tag::Int(0)),
                ("minecraft:stone", Tag::Int(1)),
                ("minecraft:water", Tag::Int(2)),
                ("minecraft:bubble_column", Tag::Int(18)),
                ("minecraft:tnt", Tag::Int(TNT as i32)),
                ("minecraft:honey_block", Tag::Int(HONEY as i32)),
            ]),
        ),
    ]))
    .unwrap();
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let root = std::env::temp_dir().join(format!(
        "horizon-client-arrow-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    ));
    std::fs::create_dir(&root).unwrap();
    std::fs::write(
        root.join("gameplay-facts.json"),
        serde_json::json!({"states":(0..states.len()).map(|id|serde_json::json!({"id":id})).collect::<Vec<_>>()} ).to_string(),
    )
    .unwrap();
    let behaviours = serde_json::json!({"states":(0..states.len()).map(|id|if id==1||id==20{[63,0]}else{[0,0]}).collect::<Vec<_>>(),"blocks":(["air","stone","water","bubble_column","tnt","honey_block"].iter().map(|name|serde_json::json!({"name":format!("minecraft:{name}"),"class":["Block"]})).collect::<Vec<_>>())});
    let facts = BlockFacts::load_with_behaviour_json(&root, &registry, &behaviours).unwrap();
    std::fs::remove_dir_all(root).unwrap();
    let table = Tag::compound([
        ("DataVersion", Tag::Int(horizon_world::DATA_VERSION)),
        ("states", Tag::List(states)),
        (
            "shapes",
            Tag::List(vec![
                shape_tag(&VoxelShape::empty()),
                shape_tag(&VoxelShape::block()),
            ]),
        ),
        (
            "cached_shapes",
            Tag::IntArray((0..22).map(|id| i32::from(id == 1 || id == TNT)).collect()),
        ),
    ]);
    let collision = BlockCollisionRegistry::new(Arc::new(
        CachedCollisionRegistry::from_nbt(&table, &registry).unwrap(),
    ))
    .unwrap();
    let fluids = FluidResources::from_registry(&registry, &facts, &BTreeSet::new()).unwrap();
    let mut world = World::new(BlockStateId(0), 0);
    for x in -1..=1 {
        for z in -1..=1 {
            world
                .chunks
                .insert((x, z), Arc::new(crate::chunk::Chunk::empty(x, z)));
        }
    }
    for &(p, state) in cells {
        world.set(p[0], p[1], p[2], BlockStateId(state)).unwrap();
    }
    let scene = ArrowScene {
        world: &world,
        registry: &registry,
        facts: &facts,
        collision: &collision,
        fluids: &fluids,
        loop_context: crate::test_resources::server_loop_context(),
        mob_hooks: None,
        raining: &|_| false,
        mob_griefing: rules.mob_griefing,
        tnt_explodes: true,
        owners: rules.owners,
        can_harm_player: &(),
        border: rules.border,
    };
    let mut p = Projectile::new(
        ProjectileKind::Arrow {
            base_damage: 2.0,
            critical: false,
            effect: None,
        },
        Vec3::new(0.5, 18.5, 0.5),
        None,
    );
    p.velocity = Vec3::new(1.0, 0.2, 0.0);
    p.arrow.as_mut().unwrap().synced_fire = shared_fire;
    p.arrow.as_mut().unwrap().fire_ticks = 80;
    setup(&mut p);
    let mut result = Vec::new();
    for _ in 0..ticks {
        p.arrow.as_mut().unwrap().events.clear();
        if rules.server {
            let targets = if rules.skip_unread && !reads_targets(&p) {
                &[]
            } else {
                rules.targets
            };
            tick(&mut p, &scene, targets);
        } else {
            tick_client(&mut p, &scene);
        }
        result.push(p.clone());
    }
    result
}
#[test]
fn first_water_tick_moves_before_water_inertia_and_keeps_synced_flames() {
    let mut cells = Vec::new();
    for x in -2..6 {
        for y in 16..21 {
            for z in -2..3 {
                cells.push(([x, y, z], 2));
            }
        }
    }
    for shared_fire in [false, true] {
        let steps = run(&cells, 5, shared_fire);
        let p = &steps[0];
        assert_eq!(p.position, Vec3::new(1.5, 18.7, 0.5));
        assert_eq!(p.velocity.x.to_bits(), 0x3fef_ae14_8000_0000);
        assert_eq!(p.velocity.y.to_bits(), 0x3fc2_f1aa_0000_0000);
        for p in steps {
            let st = p.arrow.as_ref().unwrap();
            assert!(st.was_touching_water);
            assert_eq!(st.fire_ticks, 0);
            assert_eq!(st.on_fire(), shared_fire);
        }
    }
}

/// `Entity.baseTick` sets the shared on-fire flag from the remaining fire
/// ticks on every flying tick, and `AbstractArrow.tick`'s stuck branch does
/// the same after its block effects (with no countdown there). A client
/// never writes the flag: it rides the server's packets.
#[test]
fn a_server_arrow_syncs_its_fire_flag_in_flight_and_stuck() {
    let rules = Rules {
        mob_griefing: true,
        owners: &(),
        server: true,
        border: None,
        targets: &[],
        skip_unread: false,
    };
    // Flying: 2 ticks of fire count down and sync, then the flag goes off
    // with them, whatever it was loaded as.
    let steps = run_in(&[], 3, true, rules, |p| {
        let a = p.arrow.as_mut().unwrap();
        a.fire_ticks = 2;
        a.synced_fire = true;
    });
    let fires: Vec<(i32, bool)> = steps
        .iter()
        .map(|p| {
            let a = p.arrow.as_ref().unwrap();
            (a.fire_ticks, a.synced_fire)
        })
        .collect();
    assert_eq!(fires, [(1, true), (0, false), (0, false)]);

    // Stuck: no countdown, but the flag follows the remaining ticks.
    let stuck = |p: &mut Projectile| {
        let a = p.arrow.as_mut().unwrap();
        a.in_ground = true;
        a.last_state = Some(BlockStateId(0));
        a.fire_ticks = 5;
        a.synced_fire = false;
    };
    let steps = run_in(&[], 2, false, rules, stuck);
    for p in &steps {
        let a = p.arrow.as_ref().unwrap();
        assert_eq!(
            (a.fire_ticks, a.synced_fire),
            (5, true),
            "stuck arrows do not count down"
        );
    }
    // On a client the stuck branch leaves the synced flag to the packets.
    let steps = run_with(&[], 1, false, stuck);
    let a = steps[0].arrow.as_ref().unwrap();
    assert_eq!((a.fire_ticks, a.synced_fire), (5, false));
}

struct ArmorStand;
impl OwnerLookup for ArmorStand {
    fn non_player_entity(&self, uuid: [i32; 4]) -> bool {
        uuid == [1, 2, 3, 4]
    }
}
fn primes_tnt(owner_uuid: Option<[i32; 4]>, mob_griefing: bool) -> bool {
    let rules = Rules {
        mob_griefing,
        owners: &ArmorStand,
        server: true,
        border: None,
        targets: &[],
        skip_unread: false,
    };
    let steps = run_in(&[([1, 18, 0], TNT)], 2, false, rules, |p| {
        p.owner_uuid = owner_uuid;
    });
    steps
        .iter()
        .flat_map(|p| &p.arrow.as_ref().unwrap().events)
        .any(|e| {
            matches!(
                e,
                ArrowEvent::Block {
                    reaction: BlockReaction::PrimeTnt,
                    ..
                }
            )
        })
}
/// `AbstractArrow.onHitBlock` reports the weapon and the block to the
/// server's hit-block enchantment effects; a client's arrow never does.
#[test]
fn a_server_arrow_reports_its_weapon_and_block_when_it_sticks() {
    let bow = || Some(crate::items::ItemStack::new("minecraft:bow", 1));
    let rules = Rules {
        mob_griefing: true,
        owners: &(),
        server: true,
        border: None,
        targets: &[],
        skip_unread: false,
    };
    let steps = run_in(&[([1, 18, 0], 1)], 2, false, rules, |p| {
        p.arrow.as_mut().unwrap().fired_from_weapon = bow();
    });
    let hits: Vec<(BlockPos, Vec3, String, &'static str)> = steps
        .iter()
        .flat_map(|p| &p.arrow.as_ref().unwrap().events)
        .filter_map(|e| match e {
            ArrowEvent::HitBlock {
                pos,
                location,
                weapon,
                projectile,
                ..
            } => Some((*pos, *location, weapon.item.to_string(), *projectile)),
            _ => None,
        })
        .collect();
    assert_eq!(hits.len(), 1, "one hit-block report: {hits:?}");
    let (pos, at, weapon, projectile) = &hits[0];
    assert_eq!(*pos, BlockPos::new(1, 18, 0));
    assert_eq!(weapon, "minecraft:bow");
    assert_eq!(*projectile, "minecraft:arrow");
    // The hit location on the stone's west face, where the clip stopped it:
    // half a step at (1, 0.2, 0) from (0.5, 18.5, 0.5).
    assert_eq!(at.x, 1.0, "on the face: {at:?}");
    assert_eq!(at.z, 0.5);
    assert_eq!(at.y, 18.6, "face height: {at:?}");
    let steps = run_with(&[([1, 18, 0], 1)], 2, false, |p| {
        p.arrow.as_mut().unwrap().fired_from_weapon = bow();
    });
    assert!(
        steps
            .iter()
            .flat_map(|p| &p.arrow.as_ref().unwrap().events)
            .all(|e| !matches!(e, ArrowEvent::HitBlock { .. })),
        "a client's arrows run no hit-block enchantment effects"
    );
}

#[test]
fn an_arrow_owned_by_an_armor_stand_needs_mob_griefing_to_prime_tnt() {
    assert!(!primes_tnt(Some([1, 2, 3, 4]), false));
    assert!(primes_tnt(Some([1, 2, 3, 4]), true));
    // An owner that isn't loaded is no owner (getOwner is null).
    assert!(primes_tnt(Some([9, 9, 9, 9]), false));
    assert!(primes_tnt(None, false));
}

/// `HoneyBlock.entityInside` from `AbstractArrow.applyEffectsFromBlocks`: an
/// arrow falling beside a honey column, 0.72 east of its centre (outside
/// `isSlidingDown`'s 0.4375 + half-width 0.25, inside the cell), slides at
/// `getNewDeltaY(-0.05)` with its fall reset, then takes its own drag (0.99F)
/// and gravity (0.05), as the trident does. One 0.65 away is inside the
/// overlap and keeps falling. 26.4's `Entity.applyEffectsFromBlocks` adds the
/// move's drop to `fallDistance` after the block effects
/// (`updateFallDistanceAndCheckFallDamage`), so the reset fall ends the tick
/// at this tick's 0.5.
#[test]
fn an_arrow_beside_honey_slides_down_it_before_its_drag_and_gravity() {
    let honey: Vec<_> = (15..=18).map(|y| ([0, y, 0], HONEY)).collect();
    let fall = |x: f64| {
        let rules = Rules {
            server: true,
            ..CLIENT
        };
        let steps = run_in(&honey, 1, false, rules, |p| {
            p.position = Vec3::new(x, 18.0, 0.5);
            p.velocity = Vec3::new(0.0, -0.5, 0.0);
            p.arrow.as_mut().unwrap().fall_distance = 5.0;
        });
        let p = &steps[0];
        (p.velocity, p.arrow.as_ref().unwrap().fall_distance)
    };
    let air = f64::from(0.99_f32);
    let (velocity, fall_distance) = fall(1.22);
    assert_eq!(velocity, Vec3::new(0.0, -0.1761260036697388, 0.0));
    assert_eq!(fall_distance, 0.5);
    assert_eq!(fall(1.15).0, Vec3::new(0.0, -0.5 * air - 0.05, 0.0));
}

#[test]
fn client_arrow_tick_waits_for_a_non_self_move_to_leave_its_block() {
    let steps = run_with(&[], 1, false, |p| {
        let arrow = p.arrow.as_mut().unwrap();
        arrow.in_ground = true;
        arrow.last_state = Some(BlockStateId(1));
    });
    let p = &steps[0];
    let arrow = p.arrow.as_ref().unwrap();
    assert!(arrow.in_ground);
    assert_eq!(p.velocity, Vec3::new(1.0, 0.2, 0.0));
}

#[test]
#[ignore = "run by client-arrow differential harness"]
fn client_arrow_parity_fixture() {
    use std::io::Write;
    let input =
        std::fs::read_to_string(std::env::var("HORIZON_CLIENT_ARROW_INPUT").unwrap()).unwrap();
    let mut output =
        std::fs::File::create(std::env::var("HORIZON_CLIENT_ARROW_OUTPUT").unwrap()).unwrap();
    let bits = |v: Vec3| {
        format!(
            "{:016x},{:016x},{:016x}",
            v.x.to_bits(),
            v.y.to_bits(),
            v.z.to_bits()
        )
    };
    for line in input.lines() {
        let row: serde_json::Value = serde_json::from_str(line).unwrap();
        let cells: Vec<_> = row["cells"]
            .as_array()
            .unwrap()
            .iter()
            .map(|cell| {
                let at = std::array::from_fn(|i| cell[i].as_i64().unwrap() as i32);
                let id = match cell[3].as_str().unwrap() {
                    "minecraft:air" => 0,
                    "minecraft:stone" => 1,
                    "minecraft:water" => {
                        2 + cell.get(4).and_then(|v| v.as_i64()).unwrap_or(0) as u32
                    }
                    "minecraft:bubble_column" => {
                        18 + u32::from(cell.get(4).and_then(|v| v.as_bool()).unwrap_or(false))
                    }
                    other => panic!("unsupported fixture block {other}"),
                };
                (at, id)
            })
            .collect();
        assert_eq!(row["position"], serde_json::json!([0.5, 18.5, 0.5]));
        assert_eq!(row["velocity"], serde_json::json!([1, 0.2, 0]));
        let steps = run_with(
            &cells,
            row["ticks"].as_u64().unwrap() as usize,
            row["sharedFire"].as_bool().unwrap_or(false),
            |p| {
                p.no_gravity = row["noGravity"].as_bool().unwrap_or(false);
                let st = p.arrow.as_mut().unwrap();
                st.no_physics = row["noPhysics"].as_bool().unwrap_or(false);
                if let Some(in_ground) = row["inGround"].as_bool() {
                    st.in_ground = in_ground;
                    p.stuck = in_ground;
                    st.life = 1199;
                }
            },
        );
        let records: Vec<_> = steps
            .iter()
            .map(|p| {
                let st = p.arrow.as_ref().unwrap();
                let mut record = format!(
                    "{}/{}/{}",
                    bits(p.position),
                    bits(p.velocity),
                    st.was_touching_water
                );
                if row.get("sharedFire").is_some() {
                    record.push_str(&format!("/{}/{}", st.fire_ticks, st.on_fire()));
                }
                if row.get("inGround").is_some() {
                    record.push_str(&format!("/{}", st.removed));
                }
                record
            })
            .collect();
        writeln!(output, "{}", records.join(" ")).unwrap();
    }
}

#[test]
fn water_bubbles_use_damped_motion_and_crit_streaks_use_original_motion() {
    let cells: Vec<_> = (-2..6)
        .flat_map(|x| (16..21).flat_map(move |y| (-2..3).map(move |z| ([x, y, z], 2))))
        .collect();
    let steps = run_with(&cells, 2, false, |p| p.set_critical(true));
    let previous = &steps[0];
    let current = &steps[1];
    let original = previous.velocity;
    let damped = original.scale(f64::from(0.6f32));
    let events = &current.arrow.as_ref().unwrap().events;
    let bubbles: Vec<_> = events
        .iter()
        .filter_map(|e| match e {
            ArrowEvent::Particle {
                kind: ArrowParticle::Bubble,
                position,
                velocity,
            } => Some((*position, *velocity)),
            _ => None,
        })
        .collect();
    assert_eq!(bubbles.len(), 4);
    for (position, velocity) in bubbles {
        assert_eq!(velocity, damped);
        assert_eq!(position, previous.position.add_vector(damped.scale(-0.25)));
    }
    let crits: Vec<_> = events
        .iter()
        .filter_map(|e| match e {
            ArrowEvent::Particle {
                kind: ArrowParticle::Crit,
                position,
                velocity,
            } => Some((*position, *velocity)),
            _ => None,
        })
        .collect();
    assert_eq!(crits.len(), 4);
    for (i, (position, velocity)) in crits.into_iter().enumerate() {
        assert_eq!(
            position,
            previous.position.add_vector(original.scale(i as f64 / 4.0))
        );
        assert_eq!(
            velocity,
            Vec3::new(-original.x, -original.y + 0.2, -original.z)
        );
    }
}
#[test]
fn air_and_stuck_arrows_leave_no_water_bubbles() {
    for critical in [false, true] {
        let steps = run_with(&[], 1, false, |p| p.set_critical(critical));
        let events = &steps[0].arrow.as_ref().unwrap().events;
        assert!(!events.iter().any(|e| matches!(
            e,
            ArrowEvent::Particle {
                kind: ArrowParticle::Bubble,
                ..
            }
        )));
        assert_eq!(
            events
                .iter()
                .filter(|e| matches!(
                    e,
                    ArrowEvent::Particle {
                        kind: ArrowParticle::Crit,
                        ..
                    }
                ))
                .count(),
            if critical { 4 } else { 0 }
        );
    }
    let steps = run_with(&[([0, 18, 0], 1)], 2, false, |p| p.set_critical(true));
    assert!(steps[1].stuck);
    assert!(
        !steps[1]
            .arrow
            .as_ref()
            .unwrap()
            .events
            .iter()
            .any(|e| matches!(e, ArrowEvent::Particle { .. }))
    );
}
#[test]
fn remote_arrow_preserves_previous_rotation_as_it_turns_and_falls() {
    let steps = run_with(&[], 30, false, |p| {
        p.shoot(
            &mut horizon_core::random::EntityRandom::own(horizon_core::random::LegacyRandom::new(
                7,
            )),
            [0.0, 1.0, 0.0],
            0.3,
            0.0,
        );
        assert_eq!(p.previous_pitch, p.pitch);
        assert_eq!(p.previous_yaw, p.yaw);
        assert!((p.pitch - 90.0).abs() < 1e-4);
    });
    for pair in steps.windows(2) {
        assert_eq!(pair[1].previous_pitch, pair[0].pitch);
        assert_eq!(pair[1].previous_yaw, pair[0].yaw);
    }
    assert!(steps.last().unwrap().pitch < 0.0);
}
/// `Entity.playSound` hands `Level.playSound` no player and
/// `ClientLevel.playSeededSound` plays only for its own player, so a client's
/// arrow makes no sound itself: the server's sound packets carry its hit and
/// splash.
#[test]
fn a_client_arrow_hitting_stone_or_entering_water_plays_no_sound_itself() {
    let stone = run(&[([1, 18, 0], 1)], 2, false);
    assert!(
        stone.iter().any(|p| p.stuck),
        "the arrow sticks in the stone"
    );
    let mut water = Vec::new();
    for x in 2..8 {
        for y in 16..21 {
            for z in -2..3 {
                water.push(([x, y, z], 2));
            }
        }
    }
    let wet = run(&water, 4, false);
    assert!(
        wet.last()
            .unwrap()
            .arrow
            .as_ref()
            .unwrap()
            .was_touching_water,
        "the arrow entered the water"
    );
    for p in stone.iter().chain(&wet) {
        let events = &p.arrow.as_ref().unwrap().events;
        assert!(
            !events.iter().any(|e| matches!(e, ArrowEvent::Sound { .. })),
            "{events:?}"
        );
    }
}

/// `AbstractArrow.tick`'s `clipIncludingBorder`, then `hitTargetOrDeflectSelf`'s
/// border branch: an arrow shot east at a border whose east edge is x = 1
/// stops on it and comes back at a tenth of its speed, unstuck and silent.
/// A client's `deflect` turns nothing, so its copy only stops there.
#[test]
fn an_arrow_bounces_back_off_the_world_border() {
    let border = Some([-4.5, -4.5, 1.0, 5.5]);
    let at_border = 1.0 - f64::from(1.0e-5_f32);
    let server = Rules {
        mob_griefing: true,
        owners: &(),
        server: true,
        border,
        targets: &[],
        skip_unread: false,
    };
    let steps = run_in(&[], 1, false, server, |_| {});
    let p = &steps[0];
    let st = p.arrow.as_ref().unwrap();
    assert_eq!(p.position, Vec3::new(at_border, 18.7, 0.5));
    // (1, 0.2, 0) * -0.1, then the air drag and gravity.
    let drag = f64::from(0.99_f32);
    assert_eq!(p.velocity.x, -0.1 * drag);
    assert_eq!(p.velocity.y, 0.2 * -0.1 * drag - 0.05);
    assert!(!st.in_ground && !st.removed);
    assert!(p.needs_sync);
    assert!(
        !st.events
            .iter()
            .any(|e| matches!(e, ArrowEvent::Sound { .. }))
    );

    let client = Rules {
        server: false,
        ..server
    };
    let p = &run_in(&[], 1, false, client, |_| {})[0];
    assert_eq!(p.position, Vec3::new(at_border, 18.7, 0.5));
    assert!(p.velocity.x > 0.0);
}

/// A stuck arrow's tick reads no box (`reads_targets` is false): handed none on those ticks, an arrow stuck in
/// stone and one that falls once its block is gone onto a box below tick exactly as when handed every box.
#[test]
fn a_stuck_arrow_reads_no_target_box() {
    use crate::mobs::Who;
    let below = Aabb::new(Vec3::new(0.2, 16.0, 0.2), Vec3::new(0.8, 17.8, 0.8));
    let around = Aabb::new(Vec3::new(-1.0, 17.0, -1.0), Vec3::new(4.0, 21.0, 2.0));
    let targets = [(Who::Mob(5), below), (Who::Mob(6), around)];
    // One random and UUID for every run (a new projectile draws its own).
    let template = Projectile::new(ProjectileKind::Snowball, Vec3::ZERO, None);
    let same = |p: &mut Projectile| {
        p.random = template.random.clone();
        p.uuid = template.uuid;
    };
    let falls = |p: &mut Projectile| {
        same(p);
        p.position = Vec3::new(0.5, 19.5, 0.5);
        p.velocity = Vec3::ZERO;
        let st = p.arrow.as_mut().unwrap();
        st.in_ground = true;
        st.last_state = Some(BlockStateId(1));
    };
    let sticks = |p: &mut Projectile| {
        same(p);
        p.owner = Some(Who::Mob(6));
    };
    let wall = [([2, 18, 0], 1), ([2, 19, 0], 1)];
    for (cells, setup) in [
        (&[][..], &falls as &dyn Fn(&mut Projectile)),
        (&wall[..], &sticks),
    ] {
        let rules = |targets, skip_unread| Rules {
            mob_griefing: true,
            owners: &(),
            server: true,
            border: None,
            targets,
            skip_unread,
        };
        let every = run_in(cells, 40, false, rules(&targets, false), setup);
        let read = run_in(cells, 40, false, rules(&targets, true), setup);
        let none = run_in(cells, 40, false, rules(&[], false), setup);
        assert_eq!(every, read);
        if cells.is_empty() {
            assert_ne!(every, none, "the falling arrow meets a box");
        } else {
            assert!(
                every.iter().filter(|p| p.stuck).count() > 20,
                "the arrow sticks in the wall"
            );
        }
    }
}
