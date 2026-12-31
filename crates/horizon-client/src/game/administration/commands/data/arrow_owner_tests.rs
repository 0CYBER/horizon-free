use super::Target;
use horizon_core::nbt::Tag;

#[test]
#[ignore = "daily"]
fn loaded_arrow_getter_uses_registered_owner_reference_without_raw() {
    let root = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
    let mut resources = None;
    let mut game = crate::game::game_tests::tests::loaded_game(
        &mut resources,
        root,
        crate::game::execution_role::ExecutionRole::IntegratedServer,
    );
    game.build_registries();

    let position = Tag::List(vec![
        Tag::Double(8.5_f64.to_bits()),
        Tag::Double(202.0_f64.to_bits()),
        Tag::Double(4.5_f64.to_bits()),
    ]);
    let mob_uuid = [213, 1, 2, 3];
    let mob = Tag::compound([
        ("id", Tag::String("minecraft:pig".into())),
        ("UUID", Tag::IntArray(mob_uuid.to_vec())),
        ("Pos", position.clone()),
        ("Health", Tag::Float(10.0_f32.to_bits())),
        ("NoAI", Tag::Byte(1)),
    ]);
    game.load_mob(mob, None).unwrap();
    assert!(game.mob_by_uuid(mob_uuid).is_some());
    let time = game.world.game_time;
    for (index, owner) in [Some(mob_uuid), Some([213, 91, 92, 93]), None]
        .into_iter()
        .enumerate()
    {
        let uuid = [213, 10, 0, index as i32 + 1];
        let mut tag = Tag::compound([
            ("id", Tag::String("minecraft:arrow".into())),
            ("UUID", Tag::IntArray(uuid.to_vec())),
            ("Pos", position.clone()),
            ("NoGravity", Tag::Byte(1)),
            ("CustomName", Tag::String("kept name".into())),
            ("Tags", Tag::List(vec![Tag::String("kept_tag".into())])),
        ]);
        if let (Some(owner), Tag::Compound(fields)) = (owner, &mut tag) {
            fields.insert("Owner".into(), Tag::IntArray(owner.to_vec()));
        }
        game.load_arrow(tag, Some(uuid), None);
        let p = game.creatures.projectiles.last().unwrap();
        // Prove actual loader adoption before reading any saved NBT.
        assert_eq!(p.owner_uuid, owner);
        let id = p.id;
        assert_eq!(game.persist.uuids.get(&id), Some(&uuid));
        let expected = owner.map(|u| Tag::IntArray(u.to_vec()));
        let loaded_raw = game.persist.raw.get(&id).cloned();
        let mut stale = loaded_raw.clone().unwrap();
        if let Tag::Compound(fields) = &mut stale {
            fields.insert("Owner".into(), Tag::IntArray(vec![99; 4]));
        }
        let mut raw_cases = vec![None, loaded_raw];
        // A positive modeled reference must overwrite a conflicting raw UUID.
        // Generic stale optional-key cleanup is outside this getter bridge.
        if owner.is_some() {
            raw_cases.push(Some(stale));
        }
        for raw in raw_cases {
            if let Some(raw) = &raw {
                game.persist.raw.insert(id, raw.clone());
            } else {
                game.persist.raw.remove(&id);
            }
            let saved = game.command_target_nbt(Target::Projectile(id)).unwrap();
            assert_eq!(saved.get("Owner"), expected.as_ref());
            assert_eq!(saved.get("UUID"), Some(&Tag::IntArray(uuid.to_vec())));
            if let Some(raw) = &raw {
                assert_eq!(saved.get("CustomName"), raw.get("CustomName"));
                assert_eq!(saved.get("Tags"), raw.get("Tags"));
            }
            assert_eq!(game.creatures.projectiles.last().unwrap().owner_uuid, owner);
            assert_eq!(game.persist.raw.get(&id), raw.as_ref());
            assert_eq!(game.world.game_time, time);
        }
    }
}
