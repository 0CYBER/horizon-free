use super::*;
use std::sync::Arc;

/// `PathfinderMob.getWalkTargetValue` and its overrides, at three positions
/// that differ only in the block below. A cow scores grass 10 and mycelium by
/// the light; a mushroom cow, whose own override replaces Animal's, mycelium
/// 10 and grass by the light; a monster the negated light; and an enderman, a
/// pillager and a warden the same 0 everywhere.
#[test]
#[ignore = "daily"]
fn a_stroll_scores_its_ground_the_way_the_jar_does() {
    let ran = crate::mobs::world::with_built_test_world(
        &[],
        |world, registry| {
            let stone = registry.default_state("minecraft:stone").unwrap();
            let grass = registry.default_state("minecraft:grass_block").unwrap();
            let mycelium = registry.default_state("minecraft:mycelium").unwrap();
            for cx in -1..1 {
                for cz in -1..1 {
                    world
                        .chunks
                        .insert((cx, cz), Arc::new(crate::chunk::Chunk::empty(cx, cz)));
                }
            }
            for x in -4..4 {
                for z in -4..4 {
                    world.set(x, 63, z, stone).unwrap();
                }
            }
            world.set(-2, 63, 0, grass).unwrap();
            world.set(0, 63, 0, stone).unwrap();
            world.set(2, 63, 0, mycelium).unwrap();
        },
        |w, types| {
            let value = |id: &str, x: i32| {
                let kind = Arc::new(types.types[id].clone());
                let m = Mob::new(1, kind, Vec3::ZERO, 0.0);
                walk_target_value(&m, w, [x, 64, 0])
            };
            // The light term of the middle position, which the report quotes.
            let light = w.brightness(0, 64, 0) - 0.5;
            // A cow: grass 10, mycelium and stone by the light.
            assert_eq!(value("minecraft:cow", -2), 10.0, "cow on grass");
            assert_eq!(value("minecraft:cow", 0), light, "cow on stone");
            assert_eq!(value("minecraft:cow", 2), light, "cow on mycelium");
            // A mushroom cow: mycelium 10, grass by the light, not 10.
            assert_eq!(
                value("minecraft:mooshroom", 2),
                10.0,
                "mooshroom on mycelium"
            );
            assert_eq!(
                value("minecraft:mooshroom", -2),
                light,
                "mooshroom on grass"
            );
            // A monster: the negated light, on grass like anywhere else.
            assert_eq!(value("minecraft:zombie", -2), -light, "zombie");
            // The three that score every position the same.
            for flat in [
                "minecraft:enderman",
                "minecraft:pillager",
                "minecraft:warden",
            ] {
                assert_eq!(value(flat, -2), 0.0, "{flat} on grass");
                assert_eq!(value(flat, 0), 0.0, "{flat} on stone");
                assert_eq!(value(flat, 2), 0.0, "{flat} on mycelium");
            }
        },
    );
    // Without the extracted vanilla data the world cannot be built.
    assert!(ran, "vanilla data is missing");
}

#[test]
fn static_mannequin_fast_path_ticks_and_invalidates_on_world_edit_or_teleport() {
    let mut kind = (*crate::mobs::sensor_scan_tests::kind()).clone();
    kind.id = "minecraft:mannequin".into();
    kind.species = Species::Mannequin;
    kind.category = "misc".into();
    let mut m = Mob::new(1, Arc::new(kind), Vec3::new(0.5, 71.0, 0.5), 90.0);
    m.first_tick = false;
    m.invulnerable_flag = true;
    m.extra.immovable = true;
    m.effects_dirty = false;
    m.extra.effects.push(crate::mobs::StoredEffect::new(
        "minecraft:resistance",
        -1,
        4,
    ));
    assert!(m.is_static_mannequin());
    assert!(!tick_static_mannequin(&mut m, 42, -64));

    m.extra.static_env_stamp = Some((
        42,
        [0.5_f64.to_bits(), 71.0_f64.to_bits(), 0.5_f64.to_bits()],
        [m.width().to_bits(), m.height().to_bits()],
    ));
    let age_before = m.age;
    assert!(tick_static_mannequin(&mut m, 42, -64));
    assert_eq!(m.age, age_before + 1);

    // Pose / box-size change invalidates the stamp -> falls back to full tick.
    m.extra.avatar_pose = crate::pose::Pose::Crouching;
    assert!(!tick_static_mannequin(&mut m, 42, -64));
    m.extra.avatar_pose = crate::pose::Pose::Standing;
    assert!(tick_static_mannequin(&mut m, 42, -64));

    // Any block edit bumps world.revision -> automatically falls back to full tick.
    assert!(!tick_static_mannequin(&mut m, 43, -64));

    // Any teleport updates position (even with previous == position and unchanged world.revision)
    // -> position-bit stamp mismatch invalidates fast path and falls back to full tick.
    m.position = Vec3::new(10.5, 71.0, 10.5);
    m.previous = m.position;
    assert!(!tick_static_mannequin(&mut m, 42, -64));
    m.position = Vec3::new(0.5, 71.0, 0.5);
    m.previous = m.position;

    // Finite effect also falls back so duration counts down.
    m.extra
        .effects
        .push(crate::mobs::StoredEffect::new("minecraft:speed", 20, 0));
    assert!(!m.is_static_mannequin());
    assert!(!tick_static_mannequin(&mut m, 42, -64));
}

#[test]
fn static_mannequin_rejects_non_minecraft_and_hazard_blocks() {
    assert!(is_inert_static_mannequin_below("minecraft:stone"));
    assert!(is_inert_static_mannequin_inside("minecraft:air"));
    assert!(!is_inert_static_mannequin_below("mymod:magic_pad"));
    assert!(!is_inert_static_mannequin_inside("mymod:magic_pad"));
    assert!(!is_inert_static_mannequin_below("minecraft:magma_block"));
    assert!(!is_inert_static_mannequin_inside("minecraft:powder_snow"));
}
