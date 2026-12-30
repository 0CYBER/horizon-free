use super::*;
use crate::game::commands::Target;

#[test]
#[ignore = "daily"]
fn registered_interactions_save_default_and_loaded_settings() {
    let root = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
    crate::game::resource_load::integrated_test_game!(
        game,
        root,
        std::env::current_dir().unwrap().join("game")
    );
    prepare_save_floor(&mut game);
    assert!(game.run_command("forceload add 0 0"));
    let time = game.world.game_time;
    assert!(game.run_command("summon marker 10.5 200 7.5 {UUID:[I;109,0,0,4],data:{audit:7}}"));
    assert!(game.run_command("summon pig 10.5 200 8.5 {UUID:[I;109,0,0,5],NoAI:1b,NoGravity:1b,PersistenceRequired:1b,Health:10f}"));
    let marker_id = game
        .others
        .iter()
        .find(|o| game.persist.uuids.get(&o.id) == Some(&[109, 0, 0, 4]))
        .unwrap()
        .id;
    let marker_before = game.command_target_nbt(Target::Other(marker_id)).unwrap();
    let mut ids = Vec::new();
    for (n, fields) in [
        (1, ""),
        (2, ",width:1f,height:1f,response:0b"),
        (
            3,
            ",width:2.5f,height:3.5f,response:1b,attack:{player:[I;109,1,0,91],timestamp:17L},interaction:{player:[I;109,1,0,92],timestamp:23L}",
        ),
    ] {
        assert!(game.run_command(&format!("summon interaction {} 200 4.5 {{UUID:[I;109,0,0,{n}],Rotation:[15f,-30f],CustomName:\"audit\",Tags:[\"audit\"]{fields}}}", 1.5+3.0*f64::from(n-1))));
        let o = game
            .others
            .iter()
            .find(|o| game.persist.uuids.get(&o.id) == Some(&[109, 0, 0, n]))
            .unwrap();
        assert_eq!(o.kind, "minecraft:interaction");
        ids.push(o.id);
    }
    assert_eq!(
        game.command_target_nbt(Target::Other(marker_id)).unwrap(),
        marker_before
    );
    for key in ["width", "height", "response"] {
        assert!(marker_before.get(key).is_none());
    }
    let pig_id = game
        .mobs
        .iter()
        .find(|m| game.persist.uuids.get(&m.id) == Some(&[109, 0, 0, 5]))
        .unwrap()
        .id;
    let pig = game.command_target_nbt(Target::Mob(pig_id)).unwrap();
    assert_eq!(pig.get("NoAI"), Some(&Tag::Byte(1)));
    assert_eq!(pig.get("PersistenceRequired"), Some(&Tag::Byte(1)));
    let saved: Vec<_> = game
        .entity_chunks(&[(0, 0)].into(), false)
        .into_iter()
        .flat_map(|(_, tags)| tags)
        .collect();
    for (index, id) in ids.iter().enumerate() {
        let uuid = [109, 0, 0, index as i32 + 1];
        let command_tag = game.command_target_nbt(Target::Other(*id)).unwrap();
        let chunk_tag = saved
            .iter()
            .find(|tag| entity_nbt::uuid(tag) == Some(uuid))
            .unwrap();
        for tag in [&command_tag, chunk_tag] {
            assert_eq!(tag.get("UUID"), Some(&Tag::IntArray(uuid.to_vec())));
            assert_eq!(tag.get("CustomName"), Some(&Tag::String("audit".into())));
            assert_eq!(
                tag.get("Tags"),
                Some(&Tag::List(vec![Tag::String("audit".into())]))
            );
            assert_eq!(
                tag.get("width"),
                Some(&Tag::Float(
                    (if index == 2 { 2.5f32 } else { 1.0f32 }).to_bits()
                )),
                "width case {index}"
            );
            assert_eq!(
                tag.get("height"),
                Some(&Tag::Float(
                    (if index == 2 { 3.5f32 } else { 1.0f32 }).to_bits()
                ))
            );
            assert_eq!(tag.get("response"), Some(&Tag::Byte(i8::from(index == 2))));
            if index == 2 {
                for (key, n, time) in [("attack", 91, 17), ("interaction", 92, 23)] {
                    let record = tag.get(key).unwrap();
                    assert_eq!(
                        record.get("player"),
                        Some(&Tag::IntArray(vec![109, 1, 0, n]))
                    );
                    assert_eq!(record.get("timestamp"), Some(&Tag::Long(time)));
                }
            } else {
                assert!(tag.get("attack").is_none() && tag.get("interaction").is_none());
            }
        }
    }
    // The actual registered identity/position still supplies a fresh save without raw input.
    game.persist.raw.remove(&ids[0]);
    let fresh = game.command_target_nbt(Target::Other(ids[0])).unwrap();
    assert_eq!(fresh.get("UUID"), Some(&Tag::IntArray(vec![109, 0, 0, 1])));
    assert_eq!(fresh.get("width"), Some(&Tag::Float(1.0f32.to_bits())));
    assert_eq!(fresh.get("height"), Some(&Tag::Float(1.0f32.to_bits())));
    assert_eq!(fresh.get("response"), Some(&Tag::Byte(0)));
    assert_eq!(game.world.game_time, time);
}
