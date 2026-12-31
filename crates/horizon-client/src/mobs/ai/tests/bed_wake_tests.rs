use super::*;
use crate::mobs::world::with_test_world;

#[test]
#[ignore = "daily"]
fn loaded_sleeping_position_refreshes_in_actual_mob_tick() {
    use horizon_core::nbt::Tag;
    let build = |world: &mut crate::world::World,
                 registry: &horizon_world::registry::BlockRegistry| {
        world.chunks.insert(
            (0, 0),
            std::sync::Arc::new(crate::chunk::Chunk::empty(0, 0)),
        );
        let stone = registry.default_state("minecraft:stone").unwrap();
        for x in 0..12 {
            for z in 0..12 {
                world.set(x, 63, z, stone).unwrap();
            }
        }
        let mut bed = registry
            .state(registry.default_state("minecraft:red_bed").unwrap())
            .unwrap()
            .clone();
        bed.properties.insert("facing".into(), "north".into());
        bed.properties.insert("occupied".into(), "false".into());
        for (part, z) in [("head", 0), ("foot", 1)] {
            bed.properties.insert("part".into(), part.into());
            world.set(0, 64, z, registry.id(&bed).unwrap()).unwrap();
        }
    };
    let ran = crate::mobs::world::with_built_test_world(&[], build, |w, types| {
        assert_eq!(w.block_name(0, 64, 0), "minecraft:red_bed");
        assert_eq!(w.prop(0, 64, 0, "part"), Some("head"));
        assert_eq!(w.prop(0, 64, 0, "facing"), Some("north"));
        let types = [(
            "minecraft:villager".to_owned(),
            std::sync::Arc::new(types.types["minecraft:villager"].clone()),
        )]
        .into_iter()
        .collect();
        let input = horizon_core::nbt::parse_snbt(r#"{id:"minecraft:villager",Pos:[0.5d,64.5625d,0.5d],Health:20f,NoAI:1b,NoGravity:1b,PersistenceRequired:1b,sleeping_pos:[I;0,64,0],Motion:[0d,0d,0d]}"#).unwrap().0;
        let mut loaded =
            crate::entity_nbt::mob_from_nbt(&input, &types, 233, Some(w.registry)).unwrap();
        assert_eq!(
            loaded.position,
            Vec3::new(0.5, 64.5625, 0.5),
            "loading alone must not perform the first-tick correction"
        );
        assert!(loaded.first_tick && loaded.no_ai && loaded.no_gravity);
        assert!(super::super::villager::sleeping(&loaded));
        assert_eq!(
            super::super::villager::sleeping_pos(&loaded),
            Some([0, 64, 0])
        );
        let mut awake_input = input.clone();
        let Tag::Compound(ref mut fields) = awake_input else {
            unreachable!()
        };
        fields.remove(&"sleeping_pos".into());
        fields.insert(
            "Pos".into(),
            Tag::List(
                [5.5_f64, 64.0, 5.5]
                    .map(|v| Tag::Double(v.to_bits()))
                    .to_vec(),
            ),
        );
        let mut awake =
            crate::entity_nbt::mob_from_nbt(&awake_input, &types, 234, Some(w.registry)).unwrap();
        let mut normal = awake.clone();
        normal.id = 235;
        let mut normal_events = Vec::new();
        assert!(super::super::villager::start_sleeping(
            &mut normal,
            [0, 64, 0],
            w,
            &mut normal_events
        ));
        assert_eq!(normal.position, Vec3::new(0.5, 64.6875, 0.5));
        assert!(normal_events.iter().any(|e| matches!(
            e,
            MobEvent::BedOccupied {
                pos: [0, 64, 0],
                occupied: true
            }
        )));
        let mut fixture = crate::health::TestLevel::new(0);
        let mut loaded_events = Vec::new();
        for n in 1..=2 {
            assert!(loaded.tick(w, &mut fixture.level(), &mut loaded_events));
            assert_eq!(loaded.age, n);
            assert!(!loaded.first_tick);
            assert_eq!(
                loaded.position,
                Vec3::new(0.5, 64.6875, 0.5),
                "actual loaded sleeper at tick {n}"
            );
            assert_eq!(loaded.velocity, Vec3::ZERO);
            assert_eq!(loaded.health, 20.0);
            assert_eq!(
                super::super::villager::sleeping_pos(&loaded),
                Some([0, 64, 0])
            );
            assert!(awake.tick(w, &mut fixture.level(), &mut Vec::new()));
            assert_eq!(awake.position, Vec3::new(5.5, 64.0, 5.5));
            assert!(!super::super::villager::sleeping(&awake));
            assert!(normal.tick(w, &mut fixture.level(), &mut normal_events));
            assert_eq!(normal.position, Vec3::new(0.5, 64.6875, 0.5));
            assert_eq!(normal.velocity, Vec3::ZERO);
        }
        assert!(
            !loaded_events
                .iter()
                .any(|e| matches!(e, MobEvent::BedOccupied { .. })),
            "refresh must not re-run startSleeping side effects"
        );
    });
    assert!(ran, "prepared Mob/bed world must actually run");
}

/// `LivingEntity.tick` wakes a sleeper whose bed is gone before
/// `aiStep` — `Mob.no_ai` skips the step, not the check (#7875).
fn no_ai_sleeper() -> Option<Mob> {
    let mut out = None;
    with_test_world(&[], |w, types| {
        let kind = std::sync::Arc::new(types.types["minecraft:villager"].clone());
        let mut m = Mob::new(1, kind, Vec3::new(0.5, 64.0, 0.5), 0.0);
        m.no_ai = true;
        let mut events = Vec::new();
        // The empty world is all air: the "bed" it lies in is gone.
        assert!(super::super::villager::start_sleeping(
            &mut m,
            [0, 64, 0],
            w,
            &mut events
        ));
        let mut test_level = crate::health::TestLevel::new(0);
        let level = &mut test_level.level();
        tick(&mut m, w, level, &mut events);
        out = Some(m);
    });
    out
}

/// `LivingEntity.tick`: a sleeper's xRot is 0, every tick it stays
/// asleep — a pitch held when it lay down does not ride into the bed.
#[test]
#[ignore = "daily"]
fn a_sleeping_villagers_head_pitch_is_zeroed_each_tick() {
    let build = |world: &mut crate::world::World,
                 registry: &horizon_world::registry::BlockRegistry| {
        world.chunks.insert(
            (0, 0),
            std::sync::Arc::new(crate::chunk::Chunk::empty(0, 0)),
        );
        let stone = registry.default_state("minecraft:stone").unwrap();
        for x in 0..12 {
            for z in 0..12 {
                world.set(x, 63, z, stone).unwrap();
            }
        }
        let mut bed = registry
            .state(registry.default_state("minecraft:red_bed").unwrap())
            .unwrap()
            .clone();
        bed.properties.insert("facing".into(), "north".into());
        bed.properties.insert("occupied".into(), "false".into());
        for (part, z) in [("head", 0), ("foot", 1)] {
            bed.properties.insert("part".into(), part.into());
            world.set(0, 64, z, registry.id(&bed).unwrap()).unwrap();
        }
    };
    let ran = crate::mobs::world::with_built_test_world(&[], build, |w, types| {
        let types = [(
            "minecraft:villager".to_owned(),
            std::sync::Arc::new(types.types["minecraft:villager"].clone()),
        )]
        .into_iter()
        .collect();
        let input = horizon_core::nbt::parse_snbt(
            r#"{id:"minecraft:villager",Pos:[0.5d,64.5625d,0.5d],Rotation:[0f,23f],Health:20f,NoAI:1b,NoGravity:1b,PersistenceRequired:1b,sleeping_pos:[I;0,64,0],Motion:[0d,0d,0d]}"#,
        )
        .unwrap()
        .0;
        let mut m = crate::entity_nbt::mob_from_nbt(&input, &types, 241, Some(w.registry)).unwrap();
        assert!(super::super::villager::sleeping(&m));
        assert_eq!(m.head_pitch, 23.0, "loaded looking down");
        let mut fixture = crate::health::TestLevel::new(0);
        let mut events = Vec::new();
        assert!(m.tick(w, &mut fixture.level(), &mut events));
        assert!(
            super::super::villager::sleeping(&m),
            "still asleep in its bed"
        );
        assert_eq!(m.head_pitch, 0.0, "the sleeper's xRot is 0");
    });
    assert!(ran, "prepared Mob/bed world must actually run");
}

/// `LivingEntity.tick` zeroes the sleeper's xRot after `aiStep`, so a
/// look target the tick's look control pitched the sleeping head
/// toward does not hold the pitch either.
#[test]
#[ignore = "daily"]
fn an_ai_sleepers_head_pitch_stays_zero_under_a_look_target() {
    let build = |world: &mut crate::world::World,
                 registry: &horizon_world::registry::BlockRegistry| {
        world.chunks.insert(
            (0, 0),
            std::sync::Arc::new(crate::chunk::Chunk::empty(0, 0)),
        );
        let stone = registry.default_state("minecraft:stone").unwrap();
        for x in 0..12 {
            for z in 0..12 {
                world.set(x, 63, z, stone).unwrap();
            }
        }
        let mut bed = registry
            .state(registry.default_state("minecraft:red_bed").unwrap())
            .unwrap()
            .clone();
        bed.properties.insert("facing".into(), "north".into());
        bed.properties.insert("occupied".into(), "false".into());
        for (part, z) in [("head", 0), ("foot", 1)] {
            bed.properties.insert("part".into(), part.into());
            world.set(0, 64, z, registry.id(&bed).unwrap()).unwrap();
        }
    };
    let ran = crate::mobs::world::with_built_test_world(&[], build, |w, types| {
        let types = [(
            "minecraft:villager".to_owned(),
            std::sync::Arc::new(types.types["minecraft:villager"].clone()),
        )]
        .into_iter()
        .collect();
        let input = horizon_core::nbt::parse_snbt(
            r#"{id:"minecraft:villager",Pos:[0.5d,64.5625d,0.5d],Rotation:[0f,0f],Health:20f,NoGravity:1b,PersistenceRequired:1b,sleeping_pos:[I;0,64,0],Motion:[0d,0d,0d]}"#,
        )
        .unwrap()
        .0;
        let mut m = crate::entity_nbt::mob_from_nbt(&input, &types, 242, Some(w.registry)).unwrap();
        assert!(super::super::villager::sleeping(&m));
        assert!(!m.no_ai, "an AI sleeper: its brain and look control run");
        // A target below and ahead: the tick's look control pitches
        // the head down toward it.
        m.look_at([0.5, 60.0, 5.5]);
        let mut fixture = crate::health::TestLevel::new(0);
        let mut events = Vec::new();
        assert!(m.tick(w, &mut fixture.level(), &mut events));
        assert!(
            super::super::villager::sleeping(&m),
            "still asleep in its bed"
        );
        assert_eq!(
            m.head_pitch, 0.0,
            "the post-aiStep zero wins over the look control"
        );
    });
    assert!(ran, "prepared Mob/bed world must actually run");
}

#[test]
#[ignore = "daily"]
fn a_sleeper_without_ai_still_stands_when_its_bed_is_gone() {
    let Some(m) = no_ai_sleeper() else { return };
    assert!(
        !super::super::villager::sleeping(&m),
        "a missing bed wakes a no-AI sleeper"
    );
}
