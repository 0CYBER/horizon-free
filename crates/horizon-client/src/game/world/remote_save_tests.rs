//! Remote saves are no-ops, even while another pass owns a visibility lease.
use super::*;

#[test]
#[ignore = "daily"]
fn remote_save_with_a_held_lease_is_still_a_silent_noop() {
    native_entity_refs::tests::with_client_game(|game| {
        let (pipe, _server) = horizon_protocol::connection::Pipe::pair();
        game.connect_local(pipe, "RemoteSave").unwrap();
        assert!(game.remote.is_some());
        let _lease = horizon_client::join_seq::visibility::PassLease::enter();
        let message = game.message.clone();
        assert!(game.save_game().is_ok());
        assert!(game.save_game_with(false).is_ok());
        assert_eq!(
            game.message, message,
            "a no-op save must not display a refusal"
        );
    });
}

/// `ChunkMap.saveChunksEagerly` queues POI records too: the eager save
/// installs the villagers' taken tickets first, so a bell one villager
/// holds as its meeting point saves at 31 free, not the type's max 32.
#[test]
#[ignore = "daily"]
fn eager_saves_write_a_claimed_pois_live_free_tickets() {
    use horizon_core::nbt::Tag;
    let mut resources = None;
    let mut game = crate::game::game_tests::tests::server_game(&mut resources);
    let dir = std::env::temp_dir().join(format!("horizon-eager-poi-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    game.save = std::sync::Arc::new(horizon_client::save::SaveDir::new(
        dir.clone(),
        horizon_client::save::LevelShape::OVERWORLD,
    ));
    assert!(game
        .save
        .tables
        .set(std::sync::Arc::new(horizon_client::save::SaveTables::new(
            &game.pack.assets,
        )))
        .is_ok());
    let bell = game
        .pack
        .assets
        .registry
        .default_state("minecraft:bell")
        .unwrap()
        .0;
    let chunk = Arc::make_mut(game.world.chunks.get_mut(&(0, 0)).unwrap());
    chunk.lit = true;
    chunk.set(5, 71, 5, bell);
    let kind = game.res.mob_types().get("minecraft:villager").unwrap().clone();
    let mut villager = horizon_client::mobs::Mob::new(
        77,
        kind,
        horizon_core::geometry::Vec3::new(5.5, 71.0, 5.5),
        0.0,
    );
    villager.extra.meeting = Some([5, 71, 5]);
    horizon_client::mobs::villager_brain::init(&mut villager, 0, 0, 0);
    game.mobs.push(villager);
    game.world_root = dir.clone();
    game.world.modified.insert((0, 0));
    game.save_chunks_eagerly();
    assert!(!game.world.modified.contains(&(0, 0)));
    game.save.flush().unwrap();
    let poi = game.save.read_record("poi", 0, 0).expect("POI saved");
    let Some(Tag::List(records)) = poi
        .tag
        .get("Sections")
        .and_then(|s| s.get("4"))
        .and_then(|s| s.get("Records"))
    else {
        panic!("POI records are missing");
    };
    let record = records
        .iter()
        .find(|r| r.get("pos") == Some(&Tag::IntArray(vec![5, 71, 5])))
        .expect("the bell's record");
    assert_eq!(record.get("free_tickets"), Some(&Tag::Int(31)));
    std::fs::remove_dir_all(dir).unwrap();
}
