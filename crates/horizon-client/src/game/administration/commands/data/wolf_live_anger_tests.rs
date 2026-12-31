use super::Target;
use horizon_core::nbt::Tag;

#[test]
#[ignore = "daily"]
fn live_wolf_anger_writes_use_the_level_clock_and_keep_bee_state() {
    let root = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
    let mut resources = None;
    let mut game = crate::game::game_tests::tests::loaded_game(
        &mut resources,
        root,
        crate::game::execution_role::ExecutionRole::IntegratedServer,
    );
    game.build_registries();
    game.world.game_time = 12_345;
    // Bee's independently modeled end is the first control, before the Wolf regression.
    for (kind, health, number) in [("bee", 10.0_f32, 1), ("wolf", 8.0, 2)] {
        game.mobs.clear();
        let tag = Tag::Compound(
            [
                (
                    "id".into(),
                    Tag::String(format!("minecraft:{kind}").as_str().into()),
                ),
                ("UUID".into(), Tag::IntArray(vec![316, 1, 0, number])),
                (
                    "Pos".into(),
                    Tag::List(vec![
                        Tag::Double(10.5_f64.to_bits()),
                        Tag::Double(200.0_f64.to_bits()),
                        Tag::Double(10.5_f64.to_bits()),
                    ]),
                ),
                ("Health".into(), Tag::Float(health.to_bits())),
                ("NoAI".into(), Tag::Byte(1)),
                ("NoGravity".into(), Tag::Byte(1)),
                ("Silent".into(), Tag::Byte(1)),
                ("PersistenceRequired".into(), Tag::Byte(1)),
                ("anger_end_time".into(), Tag::Long(-1)),
            ]
            .into_iter()
            .collect(),
        );
        let id = game.load_mob(tag, None).unwrap();
        let i = game.mobs.iter().position(|m| m.id == id).unwrap();
        game.mobs[i].invulnerable = 17;
        game.mobs[i].last_hurt = 2.0;
        game.mobs[i].age = 6;
        game.mobs[i].in_powder_snow = true;
        for end in [12_395, 12_395, 12_420, -1] {
            let mut tag = game.mob_tree_nbt(i);
            let Tag::Compound(fields) = &mut tag else {
                panic!("mob compound")
            };
            fields.insert("anger_end_time".into(), Tag::Long(end));
            game.apply_entity_nbt(Target::Mob(id), tag).unwrap();
            let saved = game.mob_tree_nbt(i);
            assert_eq!(
                saved.get("anger_end_time"),
                Some(&Tag::Long(end)),
                "{kind} end={end}"
            );
            assert_eq!(game.world.game_time, 12_345);
            assert_eq!(game.persist.uuids.get(&id), Some(&[316, 1, 0, number]));
            assert_eq!(game.mobs[i].health, health);
            assert!(game.mobs[i].no_ai);
            assert_eq!(
                (
                    game.mobs[i].invulnerable,
                    game.mobs[i].last_hurt,
                    game.mobs[i].age
                ),
                (17, 2.0, 6)
            );
            assert!(game.mobs[i].in_powder_snow, "{kind} end={end}");
        }
    }
}
